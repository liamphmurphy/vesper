//! One turn's Docker API (docker_guard.go), modelled on the former host
//! Docker backend's turn proxy. It forwards an allowlist of Engine calls to
//! the in-guest dockerd, rebuilds every container create into a sandbox (no
//! privileges, host namespaces, devices or mounts beyond the turn's own
//! paths and volumes), lets the turn touch only objects it created, and
//! stamps those with the turn's key so closing the turn removes them:
//! containers run outside the turn's cgroup and would otherwise outlive it,
//! watching the next turn's files.
//!
//! What it protects is the VM itself: turns run as uid 1000, and root inside
//! the VM would let a turn tamper with what later turns in the same run see.
//!
//! Every decision, status and message matches the Go guard; where Go ranges
//! over a map (query parameters, sysctls, endpoints) this port goes in sorted
//! or document order, so with several faults in one request the one reported
//! is stable here and random there.

use std::sync::Arc;

use http::header::{HeaderMap, HeaderValue};
use http::{Method, Request, Response, StatusCode};
use hyper::upgrade::OnUpgrade;
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::DOCKER_GUARD_LABEL;

use super::bind::{self, BindPolicy, PinHook, Pins};
use super::engine::{Engine, GuardBody, OutRequest, empty_body, forward, full_body, read_limited};
use super::gojson::{
    Object, Value, decode_strict_object, field_type_error, fold_bool, fold_get, fold_list,
    fold_map, fold_str, go_quote, is_blank, marshal, trim_space, type_error, unmarshal,
    write_string,
};
use super::gourl::{Values, clean_path, parse_query, parse_request_uri, path_escape, query_escape};

/// Bounds a request body the guard reads to inspect.
pub const MAX_GUARD_BODY: usize = 4 << 20;
/// Bounds how many containers one turn may have.
pub const MAX_TURN_CONTAINERS: usize = 20;

type Resp = Response<GuardBody>;

/// A request as it reached the guard's socket.
pub struct GuardRequest {
    pub method: Method,
    /// The request target as sent (origin or absolute form), before any
    /// decoding: the guard validates every spelling of the path.
    pub target: String,
    pub headers: HeaderMap,
    pub body: GuardBody,
    /// The client side of a protocol switch (attach, exec start).
    pub upgrade: Option<OnUpgrade>,
}

/// The request after path canonicalization: what the handlers see and
/// eventually forward.
struct Req {
    method: Method,
    /// `r.URL.Path`: the API version prefix (if any) and the cleaned path.
    url_path: Vec<u8>,
    raw_query: String,
    force_query: bool,
    headers: HeaderMap,
    body: GuardBody,
    upgrade: Option<OnUpgrade>,
}

impl Req {
    fn is(&self, m: &Method) -> bool {
        self.method == *m
    }

    fn into_out(self) -> OutRequest {
        OutRequest {
            method: self.method,
            path: self.url_path,
            raw_query: self.raw_query,
            force_query: self.force_query,
            headers: self.headers,
            body: self.body,
            upgrade: self.upgrade,
        }
    }

    /// `setGuardBody`.
    fn set_body(&mut self, v: &Value) {
        let b = marshal(v);
        let len = b.len();
        self.body = full_body(b);
        self.headers.remove("transfer-encoding");
        self.headers
            .insert("content-length", HeaderValue::from(len));
        self.headers
            .insert("content-type", HeaderValue::from_static("application/json"));
    }
}

/// The turn's guard. Cheap to share: the server holds it in an `Arc`.
pub struct DockerGuard {
    key: String,
    engine: Arc<dyn Engine>,
    binds: BindPolicy,
    /// Serializes container creation so the per-turn cap holds.
    created: tokio::sync::Mutex<()>,
    pins: Pins,
    /// Cancelled when the turn's guard closes: ends its connections, spliced
    /// streams and in-flight Engine calls.
    shutdown: CancellationToken,
}

impl DockerGuard {
    pub fn new(key: impl Into<String>, engine: Arc<dyn Engine>) -> DockerGuard {
        DockerGuard {
            key: key.into(),
            engine,
            binds: BindPolicy::default(),
            created: tokio::sync::Mutex::new(()),
            pins: Pins::default(),
            shutdown: CancellationToken::new(),
        }
    }

    /// Replaces the bind roots (tests point them at temp dirs).
    pub fn with_binds(mut self, binds: BindPolicy) -> DockerGuard {
        self.binds = binds;
        self
    }

    /// Replaces bind pinning (tests can't mount).
    pub fn with_pin_hook(mut self, hook: PinHook) -> DockerGuard {
        self.pins.hook = Some(hook);
        self
    }

    /// Pins binds under `root` (root PID 1 only).
    pub fn with_bind_root(mut self, root: impl Into<std::path::PathBuf>) -> DockerGuard {
        self.pins.root = Some(root.into());
        self
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn shutdown_token(&self) -> &CancellationToken {
        &self.shutdown
    }

    /// Stops the guard's connections (`srv.Close`).
    pub fn close(&self) {
        self.shutdown.cancel();
    }

    /// Unmounts the binds the guard pinned (after cleanup has removed the
    /// containers using them).
    pub fn unmount_binds(&self) {
        bind::unmount_pinned(&self.pins);
    }

    fn filter(&self) -> String {
        format!("{DOCKER_GUARD_LABEL}={}", self.key)
    }

    fn engine(&self) -> EngineCaller<'_> {
        EngineCaller {
            engine: self.engine.as_ref(),
            cancel: &self.shutdown,
        }
    }

    async fn forward(&self, r: Req) -> Resp {
        forward(self.engine.as_ref(), r.into_out(), &self.shutdown).await
    }

    /// `ServeHTTP`.
    pub async fn handle(&self, req: GuardRequest) -> Resp {
        let Ok(uri) = parse_request_uri(&req.target) else {
            return plain_bad_request();
        };
        let (p, url_path) = match canonicalize(&uri.path, &uri.candidates) {
            Ok(v) => v,
            Err(e) => return guard_error(StatusCode::BAD_REQUEST, e.as_bytes()),
        };
        let r = Req {
            method: req.method,
            url_path,
            raw_query: uri.raw_query,
            force_query: uri.force_query,
            headers: req.headers,
            body: req.body,
            upgrade: req.upgrade,
        };
        self.route(r, &p).await
    }

    async fn route(&self, r: Req, p: &[u8]) -> Resp {
        let trimmed = trim_slashes(p);
        let parts: Vec<&[u8]> = trimmed.split(|b| *b == b'/').collect();
        let get = r.is(&Method::GET) || r.is(&Method::HEAD);
        let post = r.is(&Method::POST);
        let delete = r.is(&Method::DELETE);
        let n = parts.len();
        let first = parts[0];
        let last = parts[n - 1];
        if get && matches!(p, b"/_ping" | b"/version" | b"/info" | b"/images/json") {
            self.forward(r).await
        } else if post && p == b"/images/create" {
            self.create_image(r).await
        } else if post && p == b"/auth" {
            self.forward(r).await
        } else if post && p == b"/build" {
            self.build(r).await
        } else if delete && n >= 2 && first == b"images" {
            // Image names may contain slashes.
            let reference = parts[1..].join(&b'/');
            self.remove_image(r, &reference).await
        } else if get
            && n >= 3
            && ((first == b"images" && (last == b"json" || last == b"history"))
                || (first == b"distribution" && last == b"json"))
        {
            self.forward(r).await
        } else if post && p == b"/containers/create" {
            self.create_container(r).await
        } else if get && p == b"/containers/json" {
            self.forward_filtered(r).await
        } else if n >= 2 && first == b"containers" {
            let action = parts[2..].join(&b'/');
            self.container(r, parts[1], &action).await
        } else if n == 3 && first == b"exec" {
            self.exec(r, parts[1], parts[2]).await
        } else if post && p == b"/networks/create" {
            self.create_network(r).await
        } else if get && p == b"/networks" {
            self.forward_filtered(r).await
        } else if n >= 2 && first == b"networks" {
            let action = parts[2..].join(&b'/');
            self.network(r, parts[1], &action).await
        } else if post && p == b"/volumes/create" {
            self.create_volume(r).await
        } else if get && p == b"/volumes" {
            self.forward_filtered(r).await
        } else if n == 2 && first == b"volumes" && (get || delete) {
            if !self.owns_volume(parts[1]).await {
                return guard_error(
                    StatusCode::NOT_FOUND,
                    &cat(&[b"no such volume in this turn: ", parts[1]]),
                );
            }
            self.forward(r).await
        } else {
            guard_error(
                StatusCode::FORBIDDEN,
                &cat(&[
                    r.method.as_str().as_bytes(),
                    b" ",
                    p,
                    b" isn't available to agents (BuildKit sessions, swarm, plugins and system calls reach past the turn)",
                ]),
            )
        }
    }

    /// `forwardFiltered`: lists only what this turn created.
    async fn forward_filtered(&self, mut r: Req) -> Resp {
        let (mut q, err) = parse_query(r.raw_query.as_bytes());
        if let Some(e) = err {
            return guard_error(StatusCode::BAD_REQUEST, format!("query: {e}").as_bytes());
        }
        let raw_filters = match single_query_param(&q, b"filters") {
            Ok(v) => v,
            Err(e) => return guard_error(StatusCode::BAD_REQUEST, e.as_bytes()),
        };
        let filters = match with_label(&raw_filters, &self.filter()) {
            Ok(f) => f,
            Err(e) => {
                return guard_error(StatusCode::BAD_REQUEST, format!("filters: {e}").as_bytes());
            }
        };
        q.set(b"filters", filters.as_bytes());
        r.raw_query = q.encode();
        self.forward(r).await
    }

    async fn owns(&self, p: &str, labels: impl Fn(&Object) -> Option<&Object>) -> bool {
        let (_, res) = self.engine().get(p).await;
        let Ok(b) = res else {
            return false;
        };
        let v = match unmarshal(&b) {
            Ok(Value::Object(info)) => labels(&info)
                .and_then(|l| l.get(DOCKER_GUARD_LABEL))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            // null leaves Go's map nil: no labels.
            Ok(Value::Null) => String::new(),
            _ => return false,
        };
        v == self.key
    }

    async fn owns_container(&self, id: &[u8]) -> bool {
        !id.is_empty()
            && self
                .owns(&format!("/containers/{}/json", path_escape(id)), |c| {
                    c.get("Config")
                        .and_then(Value::as_object)
                        .and_then(|c| c.get("Labels"))
                        .and_then(Value::as_object)
                })
                .await
    }

    async fn owns_network(&self, id: &[u8]) -> bool {
        !id.is_empty()
            && self
                .owns(&format!("/networks/{}", path_escape(id)), |n| {
                    n.get("Labels").and_then(Value::as_object)
                })
                .await
    }

    async fn owns_volume(&self, name: &[u8]) -> bool {
        !name.is_empty()
            && self
                .owns(&format!("/volumes/{}", path_escape(name)), |v| {
                    v.get("Labels").and_then(Value::as_object)
                })
                .await
    }

    async fn container(&self, mut r: Req, id: &[u8], action: &[u8]) -> Resp {
        if !container_action_allowed(action, r.method.as_str()) {
            let what = cat(&[r.method.as_str().as_bytes(), b" ", action]);
            return guard_error(
                StatusCode::FORBIDDEN,
                &cat(&[
                    trim_space(&what),
                    b" on a container isn't available to agents",
                ]),
            );
        }
        if !self.owns_container(id).await {
            return guard_error(
                StatusCode::NOT_FOUND,
                &cat(&[b"no such container in this turn: ", id]),
            );
        }
        if action == b"exec" {
            let body = match read_guard_json(std::mem::replace(&mut r.body, empty_body())).await {
                Ok(b) => b,
                Err(res) => return res,
            };
            if fold_bool(Some(&body), "Privileged") {
                return guard_error(StatusCode::FORBIDDEN, b"privileged exec isn't allowed");
            }
            let mut out = Object::new();
            out.insert("Privileged", Value::Bool(false));
            for field in [
                "AttachStdin",
                "AttachStdout",
                "AttachStderr",
                "DetachKeys",
                "Tty",
                "Env",
                "Cmd",
                "User",
                "WorkingDir",
                "ConsoleSize",
            ] {
                copy_non_null(&body, field, &mut out);
            }
            r.set_body(&Value::Object(out));
        }
        self.forward(r).await
    }

    async fn exec(&self, r: Req, id: &[u8], action: &[u8]) -> Resp {
        let allowed = (action == b"json" && r.is(&Method::GET))
            || (r.is(&Method::POST) && (action == b"start" || action == b"resize"));
        if !allowed {
            return guard_error(
                StatusCode::FORBIDDEN,
                &cat(&[
                    r.method.as_str().as_bytes(),
                    b" ",
                    action,
                    b" on an exec isn't available to agents",
                ]),
            );
        }
        let (_, res) = self
            .engine()
            .get(&format!("/exec/{}/json", path_escape(id)))
            .await;
        let owned = match res.map(|b| decode_struct_string(&b, "ContainerID")) {
            Ok(Ok(cid)) => self.owns_container(cid.as_bytes()).await,
            _ => false,
        };
        if !owned {
            return guard_error(
                StatusCode::NOT_FOUND,
                &cat(&[b"no such exec in this turn: ", id]),
            );
        }
        self.forward(r).await
    }

    async fn create_container(&self, mut r: Req) -> Resp {
        let (q, err) = parse_query(r.raw_query.as_bytes());
        if let Some(e) = err {
            return guard_error(StatusCode::BAD_REQUEST, format!("query: {e}").as_bytes());
        }
        let mut out_q = Values::new();
        for (k, vals) in q.iter() {
            if k != b"name" && k != b"platform" {
                return guard_error(
                    StatusCode::FORBIDDEN,
                    format!(
                        "container create query parameter {} isn't allowed",
                        go_quote(k)
                    )
                    .as_bytes(),
                );
            }
            match single(k, vals) {
                Ok(v) => out_q.set(k, v),
                Err(e) => return guard_error(StatusCode::BAD_REQUEST, e.as_bytes()),
            }
        }
        r.raw_query = out_q.encode();

        let body = match read_guard_json(std::mem::replace(&mut r.body, empty_body())).await {
            Ok(b) => b,
            Err(res) => return res,
        };
        let _created = self.created.lock().await;
        let count = self
            .engine()
            .get(&self.list_path("/containers/json?all=1&"))
            .await;
        let existing = match count
            .1
            .and_then(|b| decode_id_list(&b, "ID").map_err(Vec::from))
        {
            Ok(ids) => ids.len(),
            Err(e) => {
                return guard_error(
                    StatusCode::BAD_GATEWAY,
                    &cat(&[b"count this turn's containers: ", &e]),
                );
            }
        };
        if existing >= MAX_TURN_CONTAINERS {
            return guard_error(
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "a turn may have at most {MAX_TURN_CONTAINERS} containers; remove some first"
                )
                .as_bytes(),
            );
        }
        let sandboxed = match self.sandbox(&body).await {
            Ok(s) => s,
            Err(e) => return guard_error(StatusCode::FORBIDDEN, e.as_bytes()),
        };
        r.set_body(&Value::Object(sandboxed));
        self.forward(r).await
    }

    /// `"<prefix>filters=<this turn's label filter>"`.
    fn list_path(&self, prefix: &str) -> String {
        let mut filters = Object::new();
        filters.insert("label", Value::Array(vec![Value::String(self.filter())]));
        let json = marshal(&Value::Object(filters));
        format!("{prefix}filters={}", query_escape(&json))
    }

    /// `sandbox`: rebuilds a container create from fields that only shape
    /// the container. Anything that would reach past it is refused with a
    /// reason rather than dropped, so a test fails with a message instead of
    /// oddly. Lookups fold case because dockerd's decoder does.
    async fn sandbox(&self, body: &Object) -> Result<Object, String> {
        let input = fold_map(Some(body), "HostConfig");
        let refuse = |field: &str, why: &str| format!("HostConfig.{field} isn't allowed: {why}");
        if fold_bool(input, "Privileged") {
            return Err(refuse(
                "Privileged",
                "a privileged container controls the VM",
            ));
        }
        for field in [
            "CapAdd",
            "Devices",
            "DeviceRequests",
            "DeviceCgroupRules",
            "VolumesFrom",
            "Links",
        ] {
            if !fold_list(input, field).is_empty() {
                return Err(refuse(field, "it reaches past the container"));
            }
        }
        for field in ["CgroupParent", "Runtime", "Cgroup", "VolumeDriver"] {
            if !fold_str(input, field).is_empty() {
                return Err(refuse(field, "it changes how the VM runs the container"));
            }
        }
        for field in [
            "PidMode",
            "IpcMode",
            "UTSMode",
            "UsernsMode",
            "CgroupnsMode",
        ] {
            let s = fold_str(input, field);
            if s == "host" || s.starts_with("container:") {
                return Err(refuse(field, "it shares another namespace"));
            }
        }
        for opt in fold_list(input, "SecurityOpt") {
            let s = opt.as_str().unwrap_or("");
            if s != "no-new-privileges" && s != "no-new-privileges:true" {
                return Err(refuse("SecurityOpt", "only no-new-privileges is accepted"));
            }
        }

        let mut host = Object::new();
        if let Some(input) = input {
            for field in [
                "Tmpfs",
                "ShmSize",
                "Init",
                "AutoRemove",
                "Ulimits",
                "ExtraHosts",
                "ReadonlyRootfs",
                "Dns",
                "DnsOptions",
                "DnsSearch",
                "NanoCpus",
                "CpuShares",
                "CpuQuota",
                "CpuPeriod",
                "Memory",
                "MemoryReservation",
                "PidsLimit",
                "CapDrop",
                "PortBindings",
                "PublishAllPorts",
            ] {
                copy_non_null(input, field, &mut host);
            }
        }
        match fold_get(input, "OomScoreAdj") {
            None | Some(Value::Null) => {}
            Some(Value::Number(adj)) if (0.0..=1000.0).contains(adj) => {
                host.insert("OomScoreAdj", Value::Number(adj.trunc()));
            }
            Some(_) => return Err(refuse("OomScoreAdj", "must be between 0 and 1000")),
        }
        match fold_get(input, "Sysctls") {
            None | Some(Value::Null) => {}
            Some(v) => {
                let Some(sysctls) = v.as_object() else {
                    return Err(refuse("Sysctls", "must be a map of strings"));
                };
                let mut clean = Object::new();
                for (k, sv) in sysctls.iter() {
                    if !ALLOWED_CONTAINER_SYSCTLS.contains(&k) {
                        return Err(refuse(
                            "Sysctls",
                            &format!("sysctl {} isn't allowed", go_quote(k.as_bytes())),
                        ));
                    }
                    let Some(s) = sv.as_str() else {
                        return Err(refuse(
                            "Sysctls",
                            &format!("sysctl {} must have a string value", go_quote(k.as_bytes())),
                        ));
                    };
                    clean.insert(k, Value::from(s));
                }
                if !clean.is_empty() {
                    host.insert("Sysctls", Value::Object(clean));
                }
            }
        }

        host.insert(
            "SecurityOpt",
            Value::Array(vec![Value::from("no-new-privileges")]),
        );
        let restart = fold_map(input, "RestartPolicy");
        let mut rp = Object::new();
        if fold_str(restart, "Name") == "on-failure" {
            rp.insert("Name", Value::from("on-failure"));
            if let Some(restart) = restart {
                copy_non_null(restart, "MaximumRetryCount", &mut rp);
            }
        } else {
            rp.insert("Name", Value::from("no"));
        }
        host.insert("RestartPolicy", Value::Object(rp));

        let mut binds: Vec<Value> = Vec::new();
        let mut mounts: Vec<Value> = Vec::new();
        for b in fold_list(input, "Binds") {
            let spec = b.as_str().unwrap_or("");
            let parts: Vec<&str> = spec.split(':').collect();
            let src = parts[0];
            if src.starts_with('/') && parts.len() >= 2 {
                // A path bind becomes a mount, which drops propagation and
                // other options the short form can carry.
                let real = self
                    .bind_source(src)
                    .map_err(|e| refuse("Binds", &format!("{}: {e}", go_quote(spec.as_bytes()))))?;
                let read_only = parts.len() > 2 && parts[2].split(',').any(|o| o == "ro");
                mounts.push(mount_value("bind", Value::from(real), parts[1], read_only));
                continue;
            }
            if src.is_empty() || src.starts_with('.') || !self.owns_volume(src.as_bytes()).await {
                return Err(refuse(
                    "Binds",
                    &format!(
                        "{}: only paths in the checkout (under /workspace), your own files under /tmp and volumes this turn created can be mounted",
                        go_quote(spec.as_bytes())
                    ),
                ));
            }
            binds.push(Value::from(spec));
        }
        if !binds.is_empty() {
            host.insert("Binds", Value::Array(binds));
        }
        for m in fold_list(input, "Mounts") {
            let mount = m.as_object();
            let t = fold_str(mount, "Type");
            let dst = fold_str(mount, "Target");
            let ro = fold_bool(mount, "ReadOnly");
            match t {
                "tmpfs" => {
                    let mut rebuilt = Object::new();
                    rebuilt.insert("Type", Value::from("tmpfs"));
                    rebuilt.insert("Target", Value::from(dst));
                    rebuilt.insert("ReadOnly", Value::Bool(ro));
                    if let Some(topts) = fold_map(mount, "TmpfsOptions").filter(|o| !o.is_empty()) {
                        let mut clean = Object::new();
                        for field in ["SizeBytes", "Mode"] {
                            copy_non_null(topts, field, &mut clean);
                        }
                        if !clean.is_empty() {
                            rebuilt.insert("TmpfsOptions", Value::Object(clean));
                        }
                    }
                    mounts.push(Value::Object(rebuilt));
                }
                "volume" => {
                    let src = fold_str(mount, "Source");
                    if !src.is_empty() && !self.owns_volume(src.as_bytes()).await {
                        return Err(refuse(
                            "Mounts",
                            &format!(
                                "volume {} wasn't created by this turn",
                                go_quote(src.as_bytes())
                            ),
                        ));
                    }
                    // The local driver's options are a mount(2) call:
                    // type=none,o=bind binds any path.
                    let vol_opts = fold_map(mount, "VolumeOptions");
                    if fold_map(vol_opts, "DriverConfig").is_some_and(|d| !d.is_empty()) {
                        return Err(refuse("Mounts", "volume driver options can mount any path"));
                    }
                    let mut rebuilt = Object::new();
                    rebuilt.insert("Type", Value::from("volume"));
                    rebuilt.insert("Source", Value::from(src));
                    rebuilt.insert("Target", Value::from(dst));
                    rebuilt.insert("ReadOnly", Value::Bool(ro));
                    if let Some(vol_opts) = vol_opts.filter(|o| !o.is_empty()) {
                        let mut clean = Object::new();
                        copy_non_null(vol_opts, "NoCopy", &mut clean);
                        copy_non_null(vol_opts, "Labels", &mut clean);
                        if !clean.is_empty() {
                            rebuilt.insert("VolumeOptions", Value::Object(clean));
                        }
                    }
                    mounts.push(Value::Object(rebuilt));
                }
                "bind" => {
                    let src = fold_str(mount, "Source");
                    let real = self.bind_source(src).map_err(|e| {
                        refuse("Mounts", &format!("bind {}: {e}", go_quote(src.as_bytes())))
                    })?;
                    mounts.push(mount_value("bind", Value::from(real), dst, ro));
                }
                _ => {
                    return Err(refuse(
                        "Mounts",
                        &format!(
                            "{} mounts reach past the container; use a volume, a tmpfs or a bind from the checkout",
                            go_quote(t.as_bytes())
                        ),
                    ));
                }
            }
        }
        if !mounts.is_empty() {
            host.insert("Mounts", Value::Array(mounts));
        }

        // Networking: the VM's default bridge, none, or a network this turn
        // created; never the VM's own, another container's, or the run's
        // services'.
        let network = fold_str(input, "NetworkMode");
        match network {
            "" | "default" | "bridge" | "none" => {}
            n if n == "host" || n.starts_with("container:") => {
                return Err(refuse(
                    "NetworkMode",
                    "it shares the VM's or another container's network",
                ));
            }
            n => {
                if !self.owns_network(n.as_bytes()).await {
                    return Err(refuse(
                        "NetworkMode",
                        &format!(
                            "network {} wasn't created by this turn",
                            go_quote(n.as_bytes())
                        ),
                    ));
                }
            }
        }
        if !network.is_empty() {
            host.insert("NetworkMode", Value::from(network));
        }

        let mut out = Object::new();
        for field in ALLOWED_CONTAINER_CONFIG_FIELDS {
            copy_non_null(body, field, &mut out);
        }
        if let Some(nc) = fold_map(Some(body), "NetworkingConfig") {
            let mut endpoints = Object::new();
            if let Some(eps) = fold_map(Some(nc), "EndpointsConfig") {
                for (name, cfg) in eps.iter() {
                    let ok = name.is_empty()
                        || name == "default"
                        || name == "bridge"
                        || name == network
                        || self.owns_network(name.as_bytes()).await;
                    if !ok {
                        return Err(refuse(
                            "NetworkingConfig",
                            &format!(
                                "network {} wasn't created by this turn",
                                go_quote(name.as_bytes())
                            ),
                        ));
                    }
                    endpoints.insert(name, cfg.clone());
                }
            }
            let mut wrapped = Object::new();
            wrapped.insert("EndpointsConfig", Value::Object(endpoints));
            out.insert("NetworkingConfig", Value::Object(wrapped));
        }
        out.insert("HostConfig", Value::Object(host));
        out.insert("Labels", self.labels(fold_get(Some(body), "Labels")));
        Ok(out)
    }

    /// `bindSource`: validates src inside the checkout or user-owned
    /// scratch and, as root, pins it.
    fn bind_source(&self, src: &str) -> Result<String, String> {
        bind::resolve_and_pin(&self.binds, &self.pins, src)
    }

    /// `imageReplaceable`: whether a pull, import or build may (re)write
    /// `reference`: a new name; an image this VM's turns built or imported;
    /// or, for a pull, one that came from a registry (re-pulling it changes
    /// nothing a registry couldn't). Images the host pulled for the run's
    /// services are never replaced by something a turn made.
    async fn image_replaceable(&self, reference: &[u8], pull: bool) -> bool {
        let (code, res) = self
            .engine()
            .get(&format!("/images/{}/json", path_escape(reference)))
            .await;
        if code == 404 {
            return true;
        }
        let Ok(b) = res else {
            return false;
        };
        match decode_image_info(&b) {
            Err(_) => false,
            Ok(info) if !info.label.is_empty() => true,
            Ok(info) => pull && info.repo_digests > 0,
        }
    }

    /// `createImage`: pulls, or imports a tarball the client uploads (docker
    /// import). An import is labelled like a build, so it counts as made by a
    /// turn.
    async fn create_image(&self, mut r: Req) -> Resp {
        let (q, err) = parse_query(r.raw_query.as_bytes());
        if let Some(e) = err {
            return guard_error(StatusCode::BAD_REQUEST, format!("query: {e}").as_bytes());
        }
        let mut out_q = Values::new();
        for (k, vals) in q.iter() {
            if k == b"changes" {
                for v in vals {
                    out_q.add(b"changes", v);
                }
                continue;
            }
            if !ALLOWED_CREATE_IMAGE_SINGLE_PARAMS.contains(&k) {
                return guard_error(
                    StatusCode::FORBIDDEN,
                    format!("image create query parameter {} isn't allowed", go_quote(k))
                        .as_bytes(),
                );
            }
            match single(k, vals) {
                Ok(v) => out_q.set(k, v),
                Err(e) => return guard_error(StatusCode::BAD_REQUEST, e.as_bytes()),
            }
        }
        let src = out_q.get(b"fromSrc").to_vec();
        let repo = out_q.get(b"repo").to_vec();
        let tag = out_q.get(b"tag").to_vec();
        let mut reference = if src.is_empty() {
            out_q.get(b"fromImage").to_vec()
        } else {
            repo
        };
        if !tag.is_empty() && !reference.is_empty() && !reference.contains(&b'@') {
            reference.push(b':');
            reference.extend_from_slice(&tag);
        }
        if !src.is_empty() && src != b"-" {
            return guard_error(
                StatusCode::FORBIDDEN,
                b"import from a URL isn't available to agents; upload the tarball (docker import -)",
            );
        }
        if !reference.is_empty() && !self.image_replaceable(&reference, src.is_empty()).await {
            return guard_error(
                StatusCode::FORBIDDEN,
                &cat(&[
                    &reference,
                    b" already exists and wasn't made by a turn; pick another name",
                ]),
            );
        }
        if !src.is_empty() {
            out_q.add(b"changes", format!("LABEL {}", self.filter()).as_bytes());
        }
        r.raw_query = out_q.encode();
        self.forward(r).await
    }

    /// `removeImage`: a turn may clean up images turns built or imported,
    /// and nothing else: the run's service images are shared by every turn
    /// in the VM.
    async fn remove_image(&self, r: Req, reference: &[u8]) -> Resp {
        let (_, res) = self
            .engine()
            .get(&format!("/images/{}/json", path_escape(reference)))
            .await;
        let info = match res.map(|b| decode_image_info(&b)) {
            Ok(Ok(info)) => info,
            _ => {
                return guard_error(
                    StatusCode::NOT_FOUND,
                    &cat(&[b"no such image made by this run: ", reference]),
                );
            }
        };
        if info.label.is_empty() {
            return guard_error(
                StatusCode::FORBIDDEN,
                &cat(&[
                    reference,
                    b" wasn't made by a turn; only images turns build or import can be removed",
                ]),
            );
        }
        self.forward(r).await
    }

    /// `build`: a classic (non-BuildKit) build, whose RUN steps are
    /// containers with the daemon's defaults (no privileges, no mounts).
    /// BuildKit is refused because its session and gRPC streams carry
    /// requests the guard can't read.
    async fn build(&self, mut r: Req) -> Resp {
        let (q, err) = parse_query(r.raw_query.as_bytes());
        if let Some(e) = err {
            return guard_error(StatusCode::BAD_REQUEST, format!("query: {e}").as_bytes());
        }
        let mut out_q = Values::new();
        for (k, vals) in q.iter() {
            if k == b"t" {
                for tag in vals {
                    if !self.image_replaceable(tag, false).await {
                        return guard_error(
                            StatusCode::FORBIDDEN,
                            &cat(&[
                                b"tag ",
                                tag,
                                b" names an image a turn didn't make; pick another tag",
                            ]),
                        );
                    }
                    out_q.add(b"t", tag);
                }
                continue;
            }
            if !ALLOWED_BUILD_SINGLE_PARAMS.contains(&k) {
                return guard_error(
                    StatusCode::FORBIDDEN,
                    format!("build query parameter {} isn't allowed", go_quote(k)).as_bytes(),
                );
            }
            match single(k, vals) {
                Ok(v) => out_q.set(k, v),
                Err(e) => return guard_error(StatusCode::BAD_REQUEST, e.as_bytes()),
            }
        }
        let version = out_q.get(b"version");
        if !version.is_empty() && version != b"1" {
            return guard_error(
                StatusCode::FORBIDDEN,
                b"BuildKit isn't available to agents; build with DOCKER_BUILDKIT=0",
            );
        }
        let mode = out_q.get(b"networkmode");
        if !matches!(mode, b"" | b"default" | b"bridge" | b"none") {
            return guard_error(
                StatusCode::FORBIDDEN,
                format!("builds run on the default bridge, not {}", go_quote(mode)).as_bytes(),
            );
        }
        let df = out_q.get(b"dockerfile");
        if !df.is_empty()
            && let Err(e) = validate_dockerfile_param(df)
        {
            return guard_error(StatusCode::FORBIDDEN, e.as_bytes());
        }
        let raw_labels = out_q.get(b"labels");
        let own = if raw_labels.is_empty() {
            None
        } else {
            match decode_strict_object(raw_labels) {
                Ok(o) => Some(Value::Object(o)),
                Err(e) => {
                    return guard_error(StatusCode::BAD_REQUEST, format!("labels: {e}").as_bytes());
                }
            }
        };
        let labels = marshal(&self.labels(own.as_ref()));
        out_q.set(b"labels", &labels);
        out_q.set(b"version", b"1");
        r.raw_query = out_q.encode();
        self.forward(r).await
    }

    async fn create_network(&self, mut r: Req) -> Resp {
        let body = match read_guard_json(std::mem::replace(&mut r.body, empty_body())).await {
            Ok(b) => b,
            Err(res) => return res,
        };
        let driver = fold_str(Some(&body), "Driver");
        if !driver.is_empty() && driver != "bridge" {
            return guard_error(
                StatusCode::FORBIDDEN,
                b"only bridge networks are available to agents",
            );
        }
        // Driver options and custom address ranges could claim interface
        // names or routes the VM relies on; Docker picks both.
        let mut out = Object::new();
        out.insert(
            "Name",
            fold_get(Some(&body), "Name")
                .cloned()
                .unwrap_or(Value::Null),
        );
        out.insert("Driver", Value::from("bridge"));
        out.insert("Labels", self.labels(fold_get(Some(&body), "Labels")));
        for field in ["Internal", "Attachable", "CheckDuplicate", "EnableIPv6"] {
            if let Some(v) = body.fold_lookup(field) {
                out.insert(field, v.clone());
            }
        }
        r.set_body(&Value::Object(out));
        self.forward(r).await
    }

    async fn network(&self, mut r: Req, id: &[u8], action: &[u8]) -> Resp {
        let ok = (action.is_empty() && (r.is(&Method::GET) || r.is(&Method::DELETE)))
            || (r.is(&Method::POST) && (action == b"connect" || action == b"disconnect"));
        if !ok {
            return guard_error(
                StatusCode::FORBIDDEN,
                &cat(&[
                    r.method.as_str().as_bytes(),
                    b" ",
                    action,
                    b" on a network isn't available to agents",
                ]),
            );
        }
        if !self.owns_network(id).await {
            return guard_error(
                StatusCode::NOT_FOUND,
                &cat(&[b"no such network in this turn: ", id]),
            );
        }
        if action == b"connect" || action == b"disconnect" {
            let body = match read_guard_json(std::mem::replace(&mut r.body, empty_body())).await {
                Ok(b) => b,
                Err(res) => return res,
            };
            let container = fold_str(Some(&body), "Container");
            if !self.owns_container(container.as_bytes()).await {
                return guard_error(
                    StatusCode::NOT_FOUND,
                    &cat(&[b"no such container in this turn: ", container.as_bytes()]),
                );
            }
            let mut out = Object::new();
            out.insert("Container", Value::from(container));
            let field = if action == b"connect" {
                "EndpointConfig"
            } else {
                "Force"
            };
            copy_non_null(&body, field, &mut out);
            r.set_body(&Value::Object(out));
        }
        self.forward(r).await
    }

    async fn create_volume(&self, mut r: Req) -> Resp {
        let body = match read_guard_json(std::mem::replace(&mut r.body, empty_body())).await {
            Ok(b) => b,
            Err(res) => return res,
        };
        let driver = fold_str(Some(&body), "Driver");
        if !driver.is_empty() && driver != "local" {
            return guard_error(
                StatusCode::FORBIDDEN,
                b"only local volumes are available to agents",
            );
        }
        if fold_map(Some(&body), "DriverOpts").is_some_and(|o| !o.is_empty()) {
            return guard_error(
                StatusCode::FORBIDDEN,
                b"volume driver options can mount any path",
            );
        }
        let mut out = Object::new();
        out.insert(
            "Name",
            fold_get(Some(&body), "Name")
                .cloned()
                .unwrap_or(Value::Null),
        );
        out.insert("Driver", Value::from("local"));
        out.insert("Labels", self.labels(fold_get(Some(&body), "Labels")));
        r.set_body(&Value::Object(out));
        self.forward(r).await
    }

    /// `labels`: the caller's own labels plus the turn's.
    fn labels(&self, own: Option<&Value>) -> Value {
        let mut out = own.and_then(Value::as_object).cloned().unwrap_or_default();
        out.insert(DOCKER_GUARD_LABEL, Value::from(self.key.as_str()));
        Value::Object(out)
    }
}

/// Engine calls of the guard's own (`engineDo`), cancelled with the guard.
struct EngineCaller<'a> {
    engine: &'a dyn Engine,
    cancel: &'a CancellationToken,
}

impl EngineCaller<'_> {
    async fn get(&self, p: &str) -> (u16, Result<Vec<u8>, Vec<u8>>) {
        self.call(Method::GET, p).await
    }

    /// One Engine call: the status, and the body or Go's error text (a
    /// status of 300 or more is an error carrying the body).
    async fn call(&self, method: Method, p: &str) -> (u16, Result<Vec<u8>, Vec<u8>>) {
        let url_err = |e: &str| -> Vec<u8> {
            // Go's *url.Error: `Get "http://docker/...": <cause>`.
            let m = method.as_str();
            let op: String = m
                .chars()
                .take(1)
                .chain(m.chars().skip(1).flat_map(char::to_lowercase))
                .collect();
            format!(
                "{op} {}: {e}",
                go_quote(format!("http://docker{p}").as_bytes())
            )
            .into_bytes()
        };
        let mut req = Request::new(empty_body());
        *req.method_mut() = method.clone();
        match p.parse() {
            Ok(uri) => *req.uri_mut() = uri,
            Err(e) => return (0, Err(url_err(&e.to_string()))),
        }
        req.headers_mut()
            .insert("host", HeaderValue::from_static("docker"));
        let exchange = async {
            let res = self
                .engine
                .round_trip(req)
                .await
                .map_err(|e| url_err(&e.to_string()))?;
            let code = res.status().as_u16();
            let (b, _) = read_limited(res.into_body(), MAX_GUARD_BODY).await;
            Ok::<_, Vec<u8>>((code, b))
        };
        let outcome = tokio::select! {
            r = exchange => r,
            () = self.cancel.cancelled() => Err(url_err("context canceled")),
        };
        match outcome {
            Err(e) => (0, Err(e)),
            Ok((code, b)) if code >= 300 => {
                let msg = cat(&[format!("{method} {p}: {code} ").as_bytes(), trim_space(&b)]);
                // Go trims the body, so an empty one leaves a trailing space.
                (code, Err(msg))
            }
            Ok((code, b)) => (code, Ok(b)),
        }
    }
}

/// `cleanupDockerTurn`: removes what a turn created: containers (with
/// their anonymous volumes), then the networks and volumes they used.
pub async fn cleanup_docker_turn(
    engine: &dyn Engine,
    key: &str,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let caller = EngineCaller { engine, cancel };
    let mut filters = Object::new();
    filters.insert(
        "label",
        Value::Array(vec![Value::String(format!("{DOCKER_GUARD_LABEL}={key}"))]),
    );
    let q = format!(
        "filters={}",
        query_escape(&marshal(&Value::Object(filters)))
    );
    let mut errs: Vec<Vec<u8>> = Vec::new();
    let mut note = |code: u16, err: Vec<u8>| {
        if code != 404 {
            errs.push(err);
        }
    };

    let containers = match caller.get(&format!("/containers/json?all=1&{q}")).await {
        (_, Ok(b)) => decode_ids_partial(&b, None, "ID", &mut |e| note(200, e)),
        (code, Err(e)) => {
            note(code, e);
            Vec::new()
        }
    };
    for id in containers {
        let p = format!("/containers/{}?force=1&v=1", path_escape(id.as_bytes()));
        if let (code, Err(e)) = caller.call(Method::DELETE, &p).await {
            note(code, e);
        }
    }
    let networks = match caller.get(&format!("/networks?{q}")).await {
        (_, Ok(b)) => decode_ids_partial(&b, None, "ID", &mut |e| note(200, e)),
        (code, Err(e)) => {
            note(code, e);
            Vec::new()
        }
    };
    for id in networks {
        let p = format!("/networks/{}", path_escape(id.as_bytes()));
        if let (code, Err(e)) = caller.call(Method::DELETE, &p).await {
            note(code, e);
        }
    }
    let volumes = match caller.get(&format!("/volumes?{q}")).await {
        (_, Ok(b)) => decode_ids_partial(&b, Some("Volumes"), "Name", &mut |e| note(200, e)),
        (code, Err(e)) => {
            note(code, e);
            Vec::new()
        }
    };
    for name in volumes {
        let p = format!("/volumes/{}?force=1", path_escape(name.as_bytes()));
        if let (code, Err(e)) = caller.call(Method::DELETE, &p).await {
            note(code, e);
        }
    }
    if errs.is_empty() {
        return Ok(());
    }
    let joined: Vec<String> = errs
        .iter()
        .map(|e| String::from_utf8_lossy(e).into_owned())
        .collect();
    Err(format!("clean up turn {key}: {}", joined.join("\n")))
}

// ---------------------------------------------------------------------------
// Request helpers.

const ALLOWED_CONTAINER_SYSCTLS: &[&str] = &[
    "net.core.somaxconn",
    "net.ipv4.ip_unprivileged_port_start",
    "net.ipv4.ping_group_range",
    "net.ipv4.tcp_keepalive_time",
    "net.ipv4.tcp_keepalive_intvl",
    "net.ipv4.tcp_keepalive_probes",
    "kernel.shmmax",
    "kernel.shmall",
    "kernel.shmmni",
    "kernel.msgmax",
    "kernel.msgmnb",
    "kernel.msgmni",
    "kernel.sem",
];

/// Top-level container.Config fields forwarded on create. Unknown keys (such
/// as differently-cased "hostconfig" or "labels") are never forwarded.
const ALLOWED_CONTAINER_CONFIG_FIELDS: &[&str] = &[
    "Hostname",
    "Domainname",
    "User",
    "AttachStdin",
    "AttachStdout",
    "AttachStderr",
    "ExposedPorts",
    "Tty",
    "OpenStdin",
    "StdinOnce",
    "Env",
    "Cmd",
    "Healthcheck",
    "ArgsEscaped",
    "Image",
    "Volumes",
    "WorkingDir",
    "Entrypoint",
    "NetworkDisabled",
    "MacAddress",
    "OnBuild",
    "StopSignal",
    "StopTimeout",
    "Shell",
];

const ALLOWED_CREATE_IMAGE_SINGLE_PARAMS: &[&[u8]] = &[
    b"fromImage",
    b"fromSrc",
    b"repo",
    b"tag",
    b"message",
    b"platform",
];

/// Single-valued build parameters. Dangerous ones such as remote,
/// cgroupparent, securityopt, extrahosts, outputs and session are refused.
const ALLOWED_BUILD_SINGLE_PARAMS: &[&[u8]] = &[
    b"dockerfile",
    b"q",
    b"nocache",
    b"pull",
    b"rm",
    b"forcerm",
    b"buildargs",
    b"labels",
    b"target",
    b"platform",
    b"squash",
    b"cachefrom",
    b"networkmode",
    b"version",
    b"memory",
    b"memswap",
    b"cpushares",
    b"cpuperiod",
    b"cpuquota",
];

/// `containerActions`: the calls a turn may make on its own containers.
/// update is missing on purpose: it would change what create allowed.
fn container_action_allowed(action: &[u8], method: &str) -> bool {
    let methods: &[&str] = match action {
        b"json" | b"top" | b"logs" | b"stats" | b"changes" => &["GET"],
        b"start" | b"stop" | b"restart" | b"kill" | b"wait" | b"pause" | b"unpause" | b"resize"
        | b"attach" | b"rename" | b"exec" => &["POST"],
        b"archive" => &["GET", "HEAD", "PUT"],
        b"" => &["DELETE"],
        _ => &[],
    };
    methods.contains(&method)
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn trim_slashes(p: &[u8]) -> &[u8] {
    let start = p.iter().position(|b| *b != b'/').unwrap_or(p.len());
    let end = p.iter().rposition(|b| *b != b'/').map_or(start, |i| i + 1);
    &p[start..end.max(start)]
}

fn copy_non_null(from: &Object, field: &str, to: &mut Object) {
    if let Some(v) = from.fold_lookup(field)
        && *v != Value::Null
    {
        to.insert(field, v.clone());
    }
}

fn mount_value(kind: &str, source: Value, target: &str, read_only: bool) -> Value {
    let mut m = Object::new();
    m.insert("Type", Value::from(kind));
    m.insert("Source", source);
    m.insert("Target", Value::from(target));
    m.insert("ReadOnly", Value::Bool(read_only));
    Value::Object(m)
}

/// `singleQueryParam` for a key known to be present.
fn single<'a>(k: &[u8], vals: &'a [Vec<u8>]) -> Result<&'a [u8], String> {
    match vals {
        [] => Ok(&[]),
        [v] => Ok(v),
        _ => Err(format!("duplicate query parameter {}", go_quote(k))),
    }
}

fn single_query_param(q: &Values, key: &[u8]) -> Result<Vec<u8>, String> {
    single(key, q.values(key)).map(<[u8]>::to_vec)
}

fn validate_dockerfile_param(df: &[u8]) -> Result<(), String> {
    let bad = df.contains(&0)
        || df.contains(&b'\\')
        || df.starts_with(b"/")
        || df.split(|b| *b == b'/').any(|seg| seg == b"..");
    if bad {
        return Err(format!("dockerfile path {} isn't allowed", go_quote(df)));
    }
    Ok(())
}

fn api_version_len(p: &[u8]) -> Option<usize> {
    // ^/v[0-9]+(\.[0-9]+)?
    if !p.starts_with(b"/v") {
        return None;
    }
    let mut i = 2;
    let digits = |from: usize| p[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let n = digits(i);
    if n == 0 {
        return None;
    }
    i += n;
    if p.get(i) == Some(&b'.') {
        let m = digits(i + 1);
        if m > 0 {
            i += 1 + m;
        }
    }
    Some(i)
}

/// `validateRawGuardPath`: rejects dot segments, empty segments,
/// backslashes, NULs and their percent-encodings before any routing.
fn validate_raw_path(raw: &[u8]) -> Result<(), String> {
    if raw.is_empty() || raw[0] != b'/' {
        return Err("invalid request path".to_owned());
    }
    if raw.contains(&0) || raw.contains(&b'\\') {
        return Err("request path contains forbidden character".to_owned());
    }
    if raw.windows(2).any(|w| w == b"//") {
        return Err("request path contains empty segment".to_owned());
    }
    let lower = raw.to_ascii_lowercase();
    for enc in ["%2e", "%2f", "%5c", "%00"] {
        if lower.windows(3).any(|w| w == enc.as_bytes()) {
            return Err(format!("request path contains forbidden escape {enc}"));
        }
    }
    for seg in raw.split(|b| *b == b'/') {
        if seg == b"." || seg == b".." {
            return Err(format!(
                "request path contains dot segment {}",
                go_quote(seg)
            ));
        }
    }
    Ok(())
}

/// `canonicalizeGuardPath`: validates every spelling of the path, strips
/// the /vX.Y prefix, and returns the routed path plus `r.URL.Path` (so
/// dockerd receives exactly the path the guard validated).
fn canonicalize(path: &[u8], candidates: &[Vec<u8>]) -> Result<(Vec<u8>, Vec<u8>), String> {
    for raw in candidates {
        validate_raw_path(raw)?;
    }
    let cleaned = clean_path(path);
    let (ver, rest) = match api_version_len(&cleaned) {
        Some(end) if end == cleaned.len() || cleaned[end] == b'/' => cleaned.split_at(end),
        _ => cleaned.split_at(0),
    };
    let rest = if rest.is_empty() {
        b"/".as_slice()
    } else {
        rest
    };
    let rest = clean_path(rest);
    validate_raw_path(&rest)?;
    let url_path = cat(&[ver, &rest]);
    Ok((rest, url_path))
}

/// `guardError`: answers the way the Engine does, so clients show the
/// message.
fn guard_error(code: StatusCode, msg: &[u8]) -> Resp {
    let mut text = b"vesper guard: ".to_vec();
    text.extend_from_slice(msg);
    let mut body = b"{\"message\":".to_vec();
    write_string(&text, &mut body);
    body.extend_from_slice(b"}\n");
    let mut res = Response::new(full_body(body));
    *res.status_mut() = code;
    res.headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    res
}

/// What Go's server answers to a request target it can't parse, before
/// any handler runs.
fn plain_bad_request() -> Resp {
    let mut res = Response::new(full_body("400 Bad Request"));
    *res.status_mut() = StatusCode::BAD_REQUEST;
    res.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    res.headers_mut()
        .insert("connection", HeaderValue::from_static("close"));
    res
}

/// `readGuardJSON`.
async fn read_guard_json(body: GuardBody) -> Result<Object, Resp> {
    let (b, err) = read_limited(body, MAX_GUARD_BODY + 1).await;
    if let Some(e) = err {
        return Err(guard_error(
            StatusCode::BAD_REQUEST,
            format!("read request: {e}").as_bytes(),
        ));
    }
    if b.len() > MAX_GUARD_BODY {
        return Err(guard_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("request body over {MAX_GUARD_BODY} bytes").as_bytes(),
        ));
    }
    if is_blank(&b) {
        return Ok(Object::new());
    }
    decode_strict_object(&b).map_err(|e| {
        guard_error(
            StatusCode::BAD_REQUEST,
            format!("request body: {e}").as_bytes(),
        )
    })
}

/// `withLabel`: adds a label filter to an Engine filters argument, in either
/// of the two shapes clients send.
fn with_label(raw: &[u8], label: &str) -> Result<String, String> {
    // map[string][]string; None is a nil slice (marshals as null).
    let mut filters: Vec<(String, Option<Vec<String>>)> = Vec::new();
    if !raw.is_empty() {
        let (partial, err) = filters_from(raw);
        filters = partial;
        if let Some(err) = err {
            let Ok(legacy) = legacy_filters_from(raw) else {
                return Err(err);
            };
            for (k, set) in legacy {
                for (v, on) in set {
                    if on {
                        push_filter(&mut filters, &k, v);
                    }
                }
            }
        }
    }
    push_filter(&mut filters, "label", label.to_owned());
    // Written by hand rather than through Value: a nil []string marshals as
    // null but a decoded, empty one as [], and Value can't tell them apart.
    filters.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut out = vec![b'{'];
    for (i, (k, vs)) in filters.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        write_string(k.as_bytes(), &mut out);
        out.push(b':');
        match vs {
            None => out.extend_from_slice(b"null"),
            Some(vs) => {
                out.push(b'[');
                for (j, v) in vs.iter().enumerate() {
                    if j > 0 {
                        out.push(b',');
                    }
                    write_string(v.as_bytes(), &mut out);
                }
                out.push(b']');
            }
        }
    }
    out.push(b'}');
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn push_filter(filters: &mut Vec<(String, Option<Vec<String>>)>, k: &str, v: String) {
    match filters.iter_mut().find(|(fk, _)| fk == k) {
        Some((_, vs)) => vs.get_or_insert_with(Vec::new).push(v),
        None => filters.push((k.to_owned(), Some(vec![v]))),
    }
}

fn set_filter(filters: &mut Vec<(String, Option<Vec<String>>)>, k: &str, v: Option<Vec<String>>) {
    match filters.iter_mut().find(|(fk, _)| fk == k) {
        Some((_, vs)) => *vs = v,
        None => filters.push((k.to_owned(), v)),
    }
}

type Filters = Vec<(String, Option<Vec<String>>)>;

/// `json.Unmarshal` into `map[string][]string`: what decodes, and the first
/// error. Like Go, a value of the wrong type still sets its key (to nil).
fn filters_from(raw: &[u8]) -> (Filters, Option<String>) {
    let mut out: Filters = Vec::new();
    let v = match unmarshal(raw) {
        Ok(v) => v,
        Err(e) => return (out, Some(e)),
    };
    let obj = match &v {
        Value::Null => return (out, None),
        Value::Object(o) => o,
        other => return (out, Some(type_error(other, "map[string][]string"))),
    };
    let mut first: Option<String> = None;
    for (k, val) in obj.iter() {
        let decoded = match val {
            Value::Null => None,
            Value::Array(items) => {
                let mut vs = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::String(s) => vs.push(s.clone()),
                        Value::Null => vs.push(String::new()),
                        other => {
                            first.get_or_insert_with(|| type_error(other, "string"));
                            vs.push(String::new());
                        }
                    }
                }
                Some(vs)
            }
            other => {
                first.get_or_insert_with(|| type_error(other, "[]string"));
                None
            }
        };
        set_filter(&mut out, k, decoded);
    }
    (out, first)
}

/// `json.Unmarshal` into `map[string]map[string]bool`, all or nothing.
/// Values within one key come out sorted (Go ranges that map at random).
/// `map[string]map[string]bool` in document order.
type LegacyFilters = Vec<(String, Vec<(String, bool)>)>;

fn legacy_filters_from(raw: &[u8]) -> Result<LegacyFilters, ()> {
    let obj = match unmarshal(raw).map_err(|_| ())? {
        Value::Null => return Ok(Vec::new()),
        Value::Object(o) => o,
        _ => return Err(()),
    };
    let mut out: LegacyFilters = Vec::new();
    for (k, val) in obj.iter() {
        let set: Vec<(String, bool)> = match val {
            Value::Null => Vec::new(),
            Value::Object(inner) => {
                let mut set: std::collections::BTreeMap<String, bool> =
                    std::collections::BTreeMap::new();
                for (ik, iv) in inner.iter() {
                    let on = match iv {
                        Value::Bool(b) => *b,
                        Value::Null => false,
                        _ => return Err(()),
                    };
                    set.insert(ik.to_owned(), on);
                }
                set.into_iter().collect()
            }
            _ => return Err(()),
        };
        match out.iter_mut().find(|(ok, _)| ok == k) {
            Some((_, s)) => *s = set,
            None => out.push((k.to_owned(), set)),
        }
    }
    Ok(out)
}

/// A string field of a struct-shaped reply, `json.Unmarshal` style.
fn struct_string(obj: &Object, field: &str) -> Result<String, String> {
    match obj.field(field) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(other) => Err(field_type_error(other, field, "string")),
    }
}

/// `struct{ <field> string }` from an Engine reply.
fn decode_struct_string(b: &[u8], field: &str) -> Result<String, String> {
    match unmarshal(b)? {
        Value::Null => Ok(String::new()),
        Value::Object(o) => struct_string(&o, field),
        other => Err(type_error(&other, &format!("struct {{ {field} string }}"))),
    }
}

/// `[]struct{ <field> string }`, all or nothing.
fn decode_id_list(b: &[u8], field: &str) -> Result<Vec<String>, String> {
    let mut first: Option<String> = None;
    let ids = decode_ids_partial(b, None, field, &mut |e| {
        first.get_or_insert_with(|| String::from_utf8_lossy(&e).into_owned());
    });
    match first {
        Some(e) => Err(e),
        None => Ok(ids),
    }
}

/// `[]struct{ <field> string }` (or, with `wrapper`, the list under that
/// field), reporting errors but keeping what decoded, as Go does.
fn decode_ids_partial(
    b: &[u8],
    wrapper: Option<&str>,
    field: &str,
    on_err: &mut dyn FnMut(Vec<u8>),
) -> Vec<String> {
    let v = match unmarshal(b) {
        Ok(v) => v,
        Err(e) => {
            on_err(e.into_bytes());
            return Vec::new();
        }
    };
    let list_type = format!("[]struct {{ {field} string }}");
    let list = match wrapper {
        None => v,
        Some(w) => match v {
            Value::Null => return Vec::new(),
            Value::Object(o) => o.field(w).cloned().unwrap_or(Value::Null),
            other => {
                on_err(type_error(&other, &format!("struct {{ {w} {list_type} }}")).into_bytes());
                return Vec::new();
            }
        },
    };
    let items = match list {
        Value::Null => return Vec::new(),
        Value::Array(items) => items,
        other => {
            on_err(type_error(&other, &list_type).into_bytes());
            return Vec::new();
        }
    };
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::Null => ids.push(String::new()),
            Value::Object(o) => match struct_string(&o, field) {
                Ok(s) => ids.push(s),
                Err(e) => {
                    on_err(e.into_bytes());
                    ids.push(String::new());
                }
            },
            other => {
                on_err(type_error(&other, &format!("struct {{ {field} string }}")).into_bytes());
                ids.push(String::new());
            }
        }
    }
    ids
}

struct ImageInfo {
    repo_digests: usize,
    /// The turn label's value, empty when unlabelled.
    label: String,
}

/// `struct{ RepoDigests []string; Config struct{ Labels map[string]string } }`.
fn decode_image_info(b: &[u8]) -> Result<ImageInfo, String> {
    let obj = match unmarshal(b)? {
        Value::Null => {
            return Ok(ImageInfo {
                repo_digests: 0,
                label: String::new(),
            });
        }
        Value::Object(o) => o,
        other => return Err(type_error(&other, "struct")),
    };
    let repo_digests = match obj.field("RepoDigests") {
        None | Some(Value::Null) => 0,
        Some(Value::Array(items)) => {
            if let Some(bad) = items
                .iter()
                .find(|i| !matches!(i, Value::String(_) | Value::Null))
            {
                return Err(type_error(bad, "string"));
            }
            items.len()
        }
        Some(other) => return Err(field_type_error(other, "RepoDigests", "[]string")),
    };
    let label = match obj.field("Config") {
        None | Some(Value::Null) => String::new(),
        Some(Value::Object(config)) => match config.field("Labels") {
            None | Some(Value::Null) => String::new(),
            Some(Value::Object(labels)) => {
                if let Some((_, bad)) = labels
                    .iter()
                    .find(|(_, v)| !matches!(v, Value::String(_) | Value::Null))
                {
                    return Err(type_error(bad, "string"));
                }
                labels
                    .get(DOCKER_GUARD_LABEL)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            }
            Some(other) => {
                return Err(field_type_error(
                    other,
                    "Config.Labels",
                    "map[string]string",
                ));
            }
        },
        Some(other) => return Err(field_type_error(other, "Config", "struct")),
    };
    Ok(ImageInfo {
        repo_digests,
        label,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_paths_like_go() {
        assert_eq!(api_version_len(b"/v1.47/x"), Some(6));
        assert_eq!(api_version_len(b"/v1./x"), Some(3));
        assert_eq!(api_version_len(b"/version"), None);
        let ok = canonicalize(
            b"/v1.47/containers/json/",
            &[b"/v1.47/containers/json/".to_vec()],
        );
        assert_eq!(
            ok,
            Ok((
                b"/containers/json".to_vec(),
                b"/v1.47/containers/json".to_vec()
            ))
        );
    }

    #[test]
    fn with_label_matches_go_shapes() {
        assert_eq!(
            with_label(b"", "l=1"),
            Ok(r#"{"label":["l=1"]}"#.to_owned())
        );
        assert_eq!(
            with_label(br#"{"status":["running"],"a":null,"b":[]}"#, "l=1"),
            Ok(r#"{"a":null,"b":[],"label":["l=1"],"status":["running"]}"#.to_owned())
        );
        assert_eq!(
            with_label(br#"{"label":{"x=y":true,"z":false}}"#, "l=1"),
            Ok(r#"{"label":["x=y","l=1"]}"#.to_owned())
        );
        assert_eq!(
            with_label(br#"{"label":"x"}"#, "l=1"),
            Err("json: cannot unmarshal string into Go value of type []string".to_owned())
        );
    }
}
