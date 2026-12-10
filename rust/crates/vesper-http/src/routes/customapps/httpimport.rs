//! Imports Bruno (`.bru` / zip), OpenAPI 3 and cURL into an HTTP workspace.
//!
//! Ported from `server/internal/httpclient/importer.go`.

use std::collections::HashMap;
use std::io::Read as _;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::httpclient::{
    API_KEY_IN_HEADER, API_KEY_IN_QUERY, AUTH_APIKEY, AUTH_BASIC, AUTH_BEARER, AUTH_INHERIT,
    AUTH_NONE, AUTH_OAUTH2, AuthConfig, BODY_FORM_URLENCODED, BODY_JSON, BODY_MULTIPART, BODY_NONE,
    BODY_RAW, EnvVar, EnvironmentInput, FolderInput, KeyValue, OAuth2Config, RequestInput, Service,
};

/// One uploaded text file (e.g. a `.bru` file).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ImportFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub content: String,
}

/// Imports Bruno, OpenAPI 3 or cURL into an existing workspace.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ImportInput {
    /// `bru`, `openapi` or `curl`.
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub zip_base64: String,
    #[serde(default)]
    pub files: Option<Vec<ImportFile>>,
    #[serde(default)]
    pub folder_id: Option<Uuid>,
}

/// What an import created.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ImportResult {
    pub folders_created: i32,
    pub requests_created: i32,
    pub environments_created: i32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl Service {
    /// Parses and imports Bruno, OpenAPI 3 or cURL into `http_ws`.
    pub async fn import_collection(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        input: ImportInput,
    ) -> Result<ImportResult, AppError> {
        self.require_workspace(ws, http_ws).await?;
        if let Some(folder) = input.folder_id {
            self.require_folder_in(ws, http_ws, folder).await?;
        }
        match input.format.trim().to_lowercase().as_str() {
            "bru" | "bruno" => self.import_bruno(ws, http_ws, input).await,
            "curl" => self.import_curl(ws, http_ws, input).await,
            "openapi" => self.import_openapi(ws, http_ws, input).await,
            _ => Err(AppError::invalid("format", "must be bru, openapi, or curl")),
        }
    }

    async fn ensure_folder_path(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        root: Option<Uuid>,
        rel_dir: &str,
        cache: &mut HashMap<String, Uuid>,
        res: &mut ImportResult,
    ) -> Result<Option<Uuid>, AppError> {
        let cleaned = path_clean(rel_dir);
        let rel = cleaned.trim_matches(|c| c == '.' || c == '/');
        if rel.is_empty() {
            return Ok(root);
        }
        let mut parent = root;
        let mut accum = String::new();
        for part in rel.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if accum.is_empty() {
                accum = part.to_owned();
            } else {
                accum.push('/');
                accum.push_str(part);
            }
            if let Some(id) = cache.get(&accum) {
                parent = Some(*id);
                continue;
            }
            let created = self
                .create_folder(
                    ws,
                    http_ws,
                    FolderInput {
                        parent_folder_id: parent,
                        name: part.to_owned(),
                        default_auth: AuthConfig::of(AUTH_INHERIT),
                        ..FolderInput::default()
                    },
                )
                .await?;
            res.folders_created += 1;
            cache.insert(accum.clone(), created.id);
            parent = Some(created.id);
        }
        Ok(parent)
    }

    async fn import_bruno(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        input: ImportInput,
    ) -> Result<ImportResult, AppError> {
        let mut res = ImportResult::default();
        let mut files: Vec<ImportFile> = input.files.clone().unwrap_or_default();
        if !input.zip_base64.is_empty() {
            files.extend(extract_bru_zip(&input.zip_base64)?);
        }
        if files.is_empty() && !input.content.trim().is_empty() {
            files.push(ImportFile {
                path: "request.bru".to_owned(),
                content: input.content.clone(),
            });
        }
        if files.is_empty() {
            return Err(AppError::invalid(
                "files",
                "provide .bru files, zip_base64, or content",
            ));
        }
        // Sorted so environments and folder.bru come cleanly and paths are
        // deterministic.
        files.sort_by(|a, b| a.path.cmp(&b.path));
        // Strip a shared top-level directory (e.g. my-collection/...).
        let files = strip_common_root(files);

        let mut cache: HashMap<String, Uuid> = HashMap::new();

        // First pass: environments and folder.bru metadata.
        for f in &files {
            let clean = clean_import_path(&f.path);
            let lower = clean.to_lowercase();
            if !lower.ends_with(".bru") {
                continue;
            }
            if lower.starts_with("environments/") || lower.contains("/environments/") {
                let base = path_base(&clean);
                let ext = path_ext(&base);
                let name = base[..base.len() - ext.len()].to_owned();
                let vars = parse_bru_environment(&f.content);
                let lname = name.to_lowercase();
                let color = if lname.contains("prod") && !lname.contains("non") {
                    "red"
                } else if lname.contains("nonprod") || lname.contains("dev") {
                    "green"
                } else {
                    "blue"
                };
                match self
                    .create_environment(
                        ws,
                        http_ws,
                        EnvironmentInput {
                            name: name.clone(),
                            color: color.to_owned(),
                            variables: vars,
                            sort_order: 0,
                        },
                    )
                    .await
                {
                    Ok(_) => res.environments_created += 1,
                    Err(e) => res
                        .warnings
                        .push(format!("skipped environment {name}: {e}")),
                }
                continue;
            }
            if path_base(&clean).eq_ignore_ascii_case("folder.bru") {
                let dir = path_dir(&clean);
                let fid = self
                    .ensure_folder_path(ws, http_ws, input.folder_id, &dir, &mut cache, &mut res)
                    .await?;
                if let Some(fid) = fid {
                    let parsed = parse_bru_request(&path_base(&dir), &f.content);
                    if (parsed.auth.kind != AUTH_INHERIT || !parsed.headers.is_empty())
                        && let Ok(row) = self.get_folder(ws, fid).await
                    {
                        // Best effort, as in Go.
                        let _ = self
                            .update_folder(
                                ws,
                                fid,
                                FolderInput {
                                    parent_folder_id: row.parent_folder_id,
                                    name: row.name,
                                    default_auth: parsed.auth,
                                    default_headers: parsed.headers,
                                    sort_order: row.sort_order,
                                },
                            )
                            .await;
                    }
                }
            }
        }

        // Second pass: request .bru files.
        for f in &files {
            let clean = clean_import_path(&f.path);
            let lower = clean.to_lowercase();
            if !lower.ends_with(".bru") {
                continue;
            }
            let base = path_base(&clean);
            if lower.starts_with("environments/")
                || lower.contains("/environments/")
                || base.eq_ignore_ascii_case("folder.bru")
                || base.eq_ignore_ascii_case("collection.bru")
            {
                continue;
            }
            let dir = path_dir(&clean);
            let fid = self
                .ensure_folder_path(ws, http_ws, input.folder_id, &dir, &mut cache, &mut res)
                .await?;
            let ext = path_ext(&base);
            let fallback = &base[..base.len() - ext.len()];
            let mut req_in = parse_bru_request(fallback, &f.content);
            req_in.folder_id = fid;
            match self.create_request(ws, http_ws, req_in).await {
                Ok(_) => res.requests_created += 1,
                Err(e) => res.warnings.push(format!("skipped {clean}: {e}")),
            }
        }
        Ok(res)
    }

    async fn import_curl(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        input: ImportInput,
    ) -> Result<ImportResult, AppError> {
        let mut req = parse_curl(&input.content)?;
        req.folder_id = input.folder_id;
        self.create_request(ws, http_ws, req).await?;
        Ok(ImportResult {
            requests_created: 1,
            ..ImportResult::default()
        })
    }

    async fn import_openapi(
        &self,
        ws: Uuid,
        http_ws: Uuid,
        input: ImportInput,
    ) -> Result<ImportResult, AppError> {
        let mut res = ImportResult::default();
        let raw = input.content.trim();
        if raw.is_empty() {
            return Err(AppError::invalid(
                "content",
                "OpenAPI JSON or YAML is required",
            ));
        }
        let doc: serde_yaml::Value = serde_yaml::from_str(raw)
            .map_err(|e| AppError::invalid("content", format!("invalid OpenAPI JSON/YAML: {e}")))?;
        let paths = doc
            .get("paths")
            .and_then(serde_yaml::Value::as_mapping)
            .filter(|m| !m.is_empty())
            .ok_or_else(|| AppError::invalid("content", "OpenAPI document has no paths"))?;

        let mut base_url = "{{base_url}}".to_owned();
        if let Some(url) = doc
            .get("servers")
            .and_then(|s| s.get(0))
            .and_then(|s| s.get("url"))
            .and_then(serde_yaml::Value::as_str)
            && !url.trim().is_empty()
        {
            base_url = url.trim().trim_end_matches('/').to_owned();
        }

        let mut tag_folders: HashMap<String, Uuid> = HashMap::new();
        let mut path_keys: Vec<&str> = paths.keys().filter_map(serde_yaml::Value::as_str).collect();
        path_keys.sort_unstable();

        for p in path_keys {
            let Some(ops) = paths.get(p).and_then(serde_yaml::Value::as_mapping) else {
                continue;
            };
            for method in super::httpclient::VALID_METHODS {
                let Some(op) = ops.get(method.to_lowercase()) else {
                    continue;
                };
                let mut folder_id = input.folder_id;
                let tag = op
                    .get("tags")
                    .and_then(|t| t.get(0))
                    .and_then(serde_yaml::Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty());
                if let Some(tag) = tag {
                    if let Some(fid) = tag_folders.get(tag) {
                        folder_id = Some(*fid);
                    } else {
                        let created = self
                            .create_folder(
                                ws,
                                http_ws,
                                FolderInput {
                                    parent_folder_id: input.folder_id,
                                    name: tag.to_owned(),
                                    default_auth: AuthConfig::of(AUTH_INHERIT),
                                    ..FolderInput::default()
                                },
                            )
                            .await?;
                        res.folders_created += 1;
                        tag_folders.insert(tag.to_owned(), created.id);
                        folder_id = Some(created.id);
                    }
                }
                let text = |key: &str| {
                    op.get(key)
                        .and_then(serde_yaml::Value::as_str)
                        .map(str::trim)
                        .unwrap_or("")
                        .to_owned()
                };
                let mut name = text("summary");
                if name.is_empty() {
                    name = text("operationId");
                }
                if name.is_empty() {
                    name = format!("{method} {p}");
                }
                let mut params = Vec::new();
                let mut headers = Vec::new();
                if let Some(list) = op
                    .get("parameters")
                    .and_then(serde_yaml::Value::as_sequence)
                {
                    for prm in list {
                        let pname = prm
                            .get("name")
                            .and_then(serde_yaml::Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let kv = KeyValue {
                            key: pname,
                            value: String::new(),
                            enabled: true,
                        };
                        match prm.get("in").and_then(serde_yaml::Value::as_str) {
                            Some("query") => params.push(kv),
                            Some("header") => headers.push(kv),
                            _ => {}
                        }
                    }
                }
                let mut body_mode = BODY_NONE;
                let mut body = String::new();
                if let Some(content) = op
                    .get("requestBody")
                    .and_then(|r| r.get("content"))
                    .and_then(|c| c.get("application/json"))
                {
                    body_mode = BODY_JSON;
                    match content.get("example").filter(|e| !e.is_null()) {
                        Some(ex) => {
                            if let Ok(v) = serde_json::to_value(ex)
                                && let Ok(s) = serde_json::to_string_pretty(&v)
                            {
                                body = s;
                            }
                        }
                        None => body = "{}".to_owned(),
                    }
                }
                let req = RequestInput {
                    folder_id,
                    name,
                    method: method.to_owned(),
                    url: format!("{base_url}{p}"),
                    params,
                    headers,
                    auth: AuthConfig::of(AUTH_INHERIT),
                    body_mode: body_mode.to_owned(),
                    body,
                    ..RequestInput::default()
                };
                match self.create_request(ws, http_ws, req).await {
                    Ok(_) => res.requests_created += 1,
                    Err(e) => res.warnings.push(format!("skipped {method} {p}: {e}")),
                }
            }
        }
        Ok(res)
    }
}

// ---------------------------------------------------------------------------
// Go `path` helpers
// ---------------------------------------------------------------------------

/// Go `path.Clean`.
fn path_clean(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    let joined = out.join("/");
    if rooted {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}

/// Go `path.Dir`.
fn path_dir(p: &str) -> String {
    match p.rfind('/') {
        Some(i) => path_clean(&p[..=i]),
        None => ".".to_owned(),
    }
}

/// Go `path.Base`.
fn path_base(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".to_owned();
    }
    t.rsplit('/').next().unwrap_or(t).to_owned()
}

/// Go `path.Ext`.
fn path_ext(p: &str) -> String {
    for (i, c) in p.char_indices().rev() {
        if c == '/' {
            break;
        }
        if c == '.' {
            return p[i..].to_owned();
        }
    }
    String::new()
}

fn clean_import_path(raw: &str) -> String {
    let cleaned = path_clean(&raw.replace('\\', "/"));
    cleaned.strip_prefix("./").unwrap_or(&cleaned).to_owned()
}

/// Decompressed bytes and entries one Bruno zip may expand to.
const MAX_ZIP_TOTAL_BYTES: usize = 50 << 20;
const MAX_ZIP_ENTRIES: usize = 2000;

fn extract_bru_zip(b64: &str) -> Result<Vec<ImportFile>, AppError> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|_| AppError::invalid("zip_base64", "invalid base64 zip"))?;
    if raw.len() > 20 << 20 {
        return Err(AppError::invalid("zip_base64", "zip exceeds 20 MB limit"));
    }
    let mut zr = zip::ZipArchive::new(std::io::Cursor::new(raw))
        .map_err(|_| AppError::invalid("zip_base64", "invalid zip archive"))?;
    if zr.len() > MAX_ZIP_ENTRIES {
        return Err(AppError::invalid(
            "zip_base64",
            format!("zip has more than {MAX_ZIP_ENTRIES} entries"),
        ));
    }
    let mut out = Vec::new();
    let mut total = 0usize;
    for i in 0..zr.len() {
        let Ok(f) = zr.by_index(i) else { continue };
        let Ok(name) = f.name().map(|n| n.into_owned()) else {
            continue;
        };
        if f.is_dir() || !name.to_lowercase().ends_with(".bru") {
            continue;
        }
        let mut data = Vec::new();
        if f.take(2 << 20).read_to_end(&mut data).is_err() {
            continue;
        }
        total += data.len();
        if total > MAX_ZIP_TOTAL_BYTES {
            return Err(AppError::invalid(
                "zip_base64",
                "zip expands to more than 50 MB",
            ));
        }
        out.push(ImportFile {
            path: name,
            content: String::from_utf8_lossy(&data).into_owned(),
        });
    }
    Ok(out)
}

fn strip_common_root(files: Vec<ImportFile>) -> Vec<ImportFile> {
    if files.len() <= 1 {
        return files;
    }
    let mut prefix = String::new();
    for (i, f) in files.iter().enumerate() {
        let clean = clean_import_path(&f.path);
        let first = clean.split('/').next().unwrap_or("");
        if clean.split('/').count() < 2 {
            return files;
        }
        if i == 0 {
            prefix = format!("{first}/");
        } else if !clean.starts_with(&prefix) {
            return files;
        }
    }
    if prefix.is_empty() {
        return files;
    }
    files
        .into_iter()
        .map(|f| {
            let clean = clean_import_path(&f.path);
            ImportFile {
                path: clean.strip_prefix(&prefix).unwrap_or(&clean).to_owned(),
                content: f.content,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Bruno
// ---------------------------------------------------------------------------

struct BruBlock {
    name: String,
    body: String,
}

fn parse_bru_blocks(src: &str) -> Vec<BruBlock> {
    let src = src.replace("\r\n", "\n");
    let lines: Vec<&str> = src.split('\n').collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        if line.is_empty() || line.starts_with('#') {
            i += 1;
            continue;
        }
        let (name, is_map) = if let Some(n) = line.strip_suffix('{') {
            (n.trim().to_owned(), true)
        } else if let Some(n) = line.strip_suffix('[') {
            (n.trim().to_owned(), false)
        } else {
            i += 1;
            continue;
        };
        let close = if is_map { "}" } else { "]" };
        i += 1;
        let mut body: Vec<&str> = Vec::new();
        let mut depth = 1;
        let lname = name.to_lowercase();
        let raw_body = ["body:json", "body:text", "body:xml", "body:graphql"]
            .iter()
            .any(|p| lname.starts_with(p));
        while i < lines.len() {
            let cur = lines[i];
            let trimmed = cur.trim();
            if raw_body {
                // Raw JSON/text blocks end at a closing "}" in column 0.
                if cur == "}" {
                    i += 1;
                    break;
                }
            } else if is_map {
                if trimmed.ends_with('{') {
                    depth += 1;
                }
                if trimmed == "}" {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
            } else if trimmed == close {
                i += 1;
                break;
            }
            body.push(cur);
            i += 1;
        }
        blocks.push(BruBlock {
            name: lname,
            body: body.join("\n"),
        });
    }
    blocks
}

fn parse_bru_kv(body: &str) -> Vec<KeyValue> {
    let mut out = Vec::new();
    for raw in body.split('\n') {
        let mut trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut enabled = true;
        if let Some(rest) = trimmed.strip_prefix('~') {
            enabled = false;
            trimmed = rest.trim();
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        out.push(KeyValue {
            key: k.trim().to_owned(),
            value: v.trim().to_owned(),
            enabled,
        });
    }
    out
}

fn kv_to_map(kvs: &[KeyValue]) -> HashMap<String, String> {
    kvs.iter()
        .filter(|kv| kv.enabled)
        .map(|kv| (kv.key.to_lowercase(), kv.value.clone()))
        .collect()
}

fn dedent_block(body: &str) -> String {
    let lines: Vec<&str> = body
        .split('\n')
        .map(|l| l.strip_prefix("  ").unwrap_or(l))
        .collect();
    lines.join("\n").trim().to_owned()
}

fn parse_bru_environment(src: &str) -> Vec<EnvVar> {
    let mut out = Vec::new();
    for b in parse_bru_blocks(src) {
        match b.name.as_str() {
            "vars" => {
                for kv in parse_bru_kv(&b.body) {
                    out.push(EnvVar {
                        key: kv.key,
                        value: kv.value,
                        secret_handle: String::new(),
                        enabled: kv.enabled,
                    });
                }
            }
            "vars:secret" => {
                for line in b.body.split('\n') {
                    let k = line.trim().trim_end_matches(',').trim();
                    if k.is_empty() || k.starts_with('#') {
                        continue;
                    }
                    out.push(EnvVar {
                        key: k.to_owned(),
                        value: String::new(),
                        secret_handle: k.to_lowercase(),
                        enabled: true,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn parse_bru_request(fallback_name: &str, src: &str) -> RequestInput {
    let mut req = RequestInput {
        name: fallback_name.to_owned(),
        method: "GET".to_owned(),
        body_mode: BODY_NONE.to_owned(),
        auth: AuthConfig::of(AUTH_INHERIT),
        ..RequestInput::default()
    };
    let get = |m: &HashMap<String, String>, k: &str| m.get(k).cloned().unwrap_or_default();
    for b in parse_bru_blocks(src) {
        match b.name.as_str() {
            "meta" => {
                let m = kv_to_map(&parse_bru_kv(&b.body));
                let name = get(&m, "name");
                if !name.trim().is_empty() {
                    req.name = name.trim().to_owned();
                }
            }
            "get" | "post" | "put" | "patch" | "delete" | "head" | "options" => {
                req.method = b.name.to_uppercase();
                let m = kv_to_map(&parse_bru_kv(&b.body));
                let u = get(&m, "url");
                if !u.trim().is_empty() {
                    req.url = u.trim().to_owned();
                }
                match get(&m, "auth").to_lowercase().as_str() {
                    "none" => req.auth = AuthConfig::of(AUTH_NONE),
                    "inherit" => req.auth = AuthConfig::of(AUTH_INHERIT),
                    _ => {}
                }
            }
            "headers" => req.headers.extend(parse_bru_kv(&b.body)),
            "params:query" | "query" => req.params.extend(parse_bru_kv(&b.body)),
            "auth:bearer" => {
                let m = kv_to_map(&parse_bru_kv(&b.body));
                req.auth = AuthConfig {
                    kind: AUTH_BEARER.to_owned(),
                    token: get(&m, "token"),
                    ..AuthConfig::default()
                };
            }
            "auth:basic" => {
                let m = kv_to_map(&parse_bru_kv(&b.body));
                req.auth = AuthConfig {
                    kind: AUTH_BASIC.to_owned(),
                    username: get(&m, "username"),
                    password: get(&m, "password"),
                    ..AuthConfig::default()
                };
            }
            "auth:apikey" => {
                let m = kv_to_map(&parse_bru_kv(&b.body));
                let placement = get(&m, "placement");
                let place = if placement.eq_ignore_ascii_case("queryparams")
                    || placement.eq_ignore_ascii_case("query")
                {
                    API_KEY_IN_QUERY
                } else {
                    API_KEY_IN_HEADER
                };
                req.auth = AuthConfig {
                    kind: AUTH_APIKEY.to_owned(),
                    api_key_name: get(&m, "key"),
                    api_key_value: get(&m, "value"),
                    api_key_in: place.to_owned(),
                    ..AuthConfig::default()
                };
            }
            "auth:oauth2" => {
                let m = kv_to_map(&parse_bru_kv(&b.body));
                req.auth = AuthConfig {
                    kind: AUTH_OAUTH2.to_owned(),
                    oauth2: Some(OAuth2Config {
                        grant_type: "client_credentials".to_owned(),
                        token_url: get(&m, "access_token_url"),
                        client_id: get(&m, "client_id"),
                        client_secret: get(&m, "client_secret"),
                        scope: get(&m, "scope"),
                        audience: String::new(),
                    }),
                    ..AuthConfig::default()
                };
            }
            "body:json" => {
                req.body_mode = BODY_JSON.to_owned();
                req.body = dedent_block(&b.body);
            }
            "body:text" | "body:xml" | "body:graphql" => {
                req.body_mode = BODY_RAW.to_owned();
                req.body = dedent_block(&b.body);
            }
            "body:form-urlencoded" => {
                req.body_mode = BODY_FORM_URLENCODED.to_owned();
                req.body_form = parse_bru_kv(&b.body);
            }
            "body:multipart-form" => {
                req.body_mode = BODY_MULTIPART.to_owned();
                req.body_form = parse_bru_kv(&b.body);
            }
            _ => {}
        }
    }
    req
}

// ---------------------------------------------------------------------------
// cURL
// ---------------------------------------------------------------------------

/// Turns a pasted cURL command (including a browser's "Copy as cURL") into a
/// request. Flags it doesn't model (`-L`, `-s`, `--compressed`, `-o` ...) are
/// ignored.
fn parse_curl(content: &str) -> Result<RequestInput, AppError> {
    let joined = content.replace("\\\r\n", " ").replace("\\\n", " ");
    let tokens = split_shell_tokens(&joined);
    if tokens.is_empty() {
        return Err(AppError::invalid("content", "enter a cURL command"));
    }
    let mut req = RequestInput {
        method: "GET".to_owned(),
        body_mode: BODY_NONE.to_owned(),
        auth: AuthConfig::of(AUTH_INHERIT),
        ..RequestInput::default()
    };
    fn add_header(req: &mut RequestInput, raw: &str) {
        if let Some((k, v)) = raw.split_once(':') {
            req.headers.push(KeyValue {
                key: k.trim().to_owned(),
                value: v.trim().to_owned(),
                enabled: true,
            });
        }
    }
    let mut data_parts: Vec<String> = Vec::new();
    let mut json_body = false;
    let mut explicit_method = false;
    let mut i = 0;
    while i < tokens.len() {
        let mut tok = tokens[i].clone();
        if i == 0 && tok.eq_ignore_ascii_case("curl") {
            i += 1;
            continue;
        }
        // --opt=value is --opt value; -XPOST is -X POST.
        let mut inline: Option<String> = None;
        if tok.starts_with("--") {
            if let Some((k, v)) = tok.clone().split_once('=') {
                tok = k.to_owned();
                inline = Some(v.to_owned());
            }
        } else if tok.len() > 2 && tok.starts_with("-X") {
            inline = Some(tok[2..].to_owned());
            tok = "-X".to_owned();
        }
        let mut next = |i: &mut usize| -> String {
            if let Some(v) = inline.take() {
                return v;
            }
            if *i + 1 < tokens.len() {
                *i += 1;
                return tokens[*i].clone();
            }
            String::new()
        };
        match tok.as_str() {
            "-X" | "--request" => {
                req.method = next(&mut i).to_uppercase();
                explicit_method = true;
            }
            "-I" | "--head" => {
                req.method = "HEAD".to_owned();
                explicit_method = true;
            }
            "-H" | "--header" => {
                let h = next(&mut i);
                add_header(&mut req, &h);
            }
            "-b" | "--cookie" => {
                let c = next(&mut i);
                if c.contains('=') {
                    add_header(&mut req, &format!("Cookie: {c}"));
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-ascii"
            | "--data-urlencode" => data_parts.push(next(&mut i)),
            "--json" => {
                data_parts.push(next(&mut i));
                json_body = true;
            }
            "-u" | "--user" => {
                let v = next(&mut i);
                let (u, p) = v.split_once(':').unwrap_or((&v, ""));
                req.auth = AuthConfig {
                    kind: AUTH_BASIC.to_owned(),
                    username: u.to_owned(),
                    password: p.to_owned(),
                    ..AuthConfig::default()
                };
            }
            "--url" => req.url = next(&mut i),
            t if t.starts_with("http://") || t.starts_with("https://") || t.starts_with("{{") => {
                req.url = t.to_owned();
            }
            _ => {}
        }
        i += 1;
    }
    if req.url.is_empty() {
        return Err(AppError::invalid(
            "content",
            "could not find URL in cURL command",
        ));
    }
    if !data_parts.is_empty() {
        if !explicit_method {
            req.method = "POST".to_owned();
        }
        let joined = data_parts.join("&");
        let trimmed = joined.trim();
        req.body_mode = if json_body || trimmed.starts_with('{') || trimmed.starts_with('[') {
            BODY_JSON.to_owned()
        } else {
            BODY_RAW.to_owned()
        };
        req.body = joined;
        if json_body {
            let has = |req: &RequestInput, n: &str| {
                req.headers.iter().any(|h| h.key.eq_ignore_ascii_case(n))
            };
            if !has(&req, "Content-Type") {
                add_header(&mut req, "Content-Type: application/json");
            }
            if !has(&req, "Accept") {
                add_header(&mut req, "Accept: application/json");
            }
        }
    }
    let mut name = format!("{} {}", req.method, req.url);
    if name.len() > 80 {
        let mut cut = 80;
        while !name.is_char_boundary(cut) {
            cut -= 1;
        }
        name.truncate(cut);
    }
    req.name = name;
    Ok(req)
}

/// Splits a command line the way a POSIX shell would: single and double
/// quotes, backslash escapes, and bash's `$'...'` (which browsers emit for
/// bodies with newlines or quotes).
fn split_shell_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut started = false;
    let runes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < runes.len() {
        let r = runes[i];
        if escaped {
            cur.push(r);
            escaped = false;
            i += 1;
            continue;
        }
        match quote {
            Some('\'') => {
                if r == '\'' {
                    quote = None;
                } else {
                    cur.push(r);
                }
                i += 1;
                continue;
            }
            Some('$') => {
                if r == '\'' {
                    quote = None;
                } else if r == '\\' && i + 1 < runes.len() {
                    i += 1;
                    match runes[i] {
                        'n' => cur.push('\n'),
                        'r' => cur.push('\r'),
                        't' => cur.push('\t'),
                        other => cur.push(other),
                    }
                } else {
                    cur.push(r);
                }
                i += 1;
                continue;
            }
            Some('"') => {
                if r == '\\' && i + 1 < runes.len() {
                    escaped = true;
                } else if r == '"' {
                    quote = None;
                } else {
                    cur.push(r);
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        if r == '$' && i + 1 < runes.len() && runes[i + 1] == '\'' {
            quote = Some('$');
            started = true;
            i += 1;
        } else if r == '\\' {
            escaped = true;
            started = true;
        } else if r == '\'' || r == '"' {
            quote = Some(r);
            started = true;
        } else if matches!(r, ' ' | '\t' | '\n' | '\r') {
            if started {
                out.push(std::mem::take(&mut cur));
                started = false;
            }
        } else {
            cur.push(r);
            started = true;
        }
        i += 1;
    }
    if started {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip_b64(entries: &[(String, Vec<u8>)]) -> String {
        use std::io::Write as _;
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut w = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            w.start_file(name.as_str(), opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
        base64::engine::general_purpose::STANDARD.encode(buf.into_inner())
    }

    #[test]
    fn zip_import_has_total_and_entry_budgets() {
        let ok = zip_b64(&[("a.bru".into(), b"meta {}".to_vec())]);
        assert_eq!(extract_bru_zip(&ok).unwrap().len(), 1);

        // 26 entries of 2 MB each expand past 50 MB but compress to nothing.
        let big: Vec<_> = (0..26)
            .map(|i| (format!("f{i}.bru"), vec![b'a'; 2 << 20]))
            .collect();
        let err = extract_bru_zip(&zip_b64(&big)).unwrap_err();
        assert!(err.to_string().contains("zip_base64"), "{err}");

        let many: Vec<_> = (0..2001)
            .map(|i| (format!("f{i}.bru"), b"x".to_vec()))
            .collect();
        let err = extract_bru_zip(&zip_b64(&many)).unwrap_err();
        assert!(err.to_string().contains("entries"), "{err}");
    }

    #[test]
    fn go_path_helpers() {
        assert_eq!(path_clean("a//b/./c/../d"), "a/b/d");
        assert_eq!(path_clean(""), ".");
        assert_eq!(path_dir("a/b/c.bru"), "a/b");
        assert_eq!(path_dir("c.bru"), ".");
        assert_eq!(path_base("a/b/c.bru"), "c.bru");
        assert_eq!(path_ext("c.bru"), ".bru");
        assert_eq!(path_ext("a.b/c"), "");
    }

    #[test]
    fn curl_with_json_body_becomes_a_post() {
        let r = parse_curl(
            "curl 'https://api.example.com/x?y=1' -H 'Accept: text/plain' \\\n  -u bob:pw --data-raw $'{\"a\":\\'1\\'}'",
        )
        .unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.url, "https://api.example.com/x?y=1");
        assert_eq!(r.body_mode, BODY_JSON);
        assert_eq!(r.body, "{\"a\":'1'}");
        assert_eq!(r.auth.kind, AUTH_BASIC);
        assert_eq!(r.auth.username, "bob");
        assert_eq!(r.headers.len(), 1);
        assert_eq!(r.name, "POST https://api.example.com/x?y=1");
        assert!(parse_curl("curl -s").is_err());
        assert!(parse_curl("  ").is_err());
    }

    #[test]
    fn bruno_request_blocks_parse() {
        let src = "meta {\n  name: Get user\n}\n\nget {\n  url: {{base_url}}/u\n  auth: none\n}\n\nheaders {\n  X-A: 1\n  ~X-B: 2\n}\n\nbody:json {\n  {\"a\": 1}\n}\n";
        let r = parse_bru_request("fallback", src);
        assert_eq!(r.name, "Get user");
        assert_eq!(r.method, "GET");
        assert_eq!(r.url, "{{base_url}}/u");
        assert_eq!(r.auth.kind, AUTH_NONE);
        assert_eq!(r.headers.len(), 2);
        assert!(!r.headers[1].enabled);
        assert_eq!(r.body_mode, BODY_JSON);
        assert_eq!(r.body, "{\"a\": 1}");
    }

    #[test]
    fn bruno_environment_vars_and_secrets() {
        let src = "vars {\n  host: https://x.test\n}\nvars:secret [\n  API_KEY,\n  tok\n]\n";
        let vars = parse_bru_environment(src);
        assert_eq!(vars.len(), 3);
        assert_eq!(vars[1].key, "API_KEY");
        assert_eq!(vars[1].secret_handle, "api_key");
    }

    #[test]
    fn common_root_is_stripped() {
        let files = vec![
            ImportFile {
                path: "col/a/x.bru".into(),
                content: String::new(),
            },
            ImportFile {
                path: "col/y.bru".into(),
                content: String::new(),
            },
        ];
        let out = strip_common_root(files);
        assert_eq!(out[0].path, "a/x.bru");
        assert_eq!(out[1].path, "y.bru");
    }
}
