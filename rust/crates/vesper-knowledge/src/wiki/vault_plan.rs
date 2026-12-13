//! Validating a vault archive
//! and planning what an import will do, plus link rewriting.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Read, Seek};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;
use zip::ZipArchive;

use super::vault::{go_path_base, go_path_ext, member_name, split_frontmatter};
use crate::artifacts::{self, MAX_MARKDOWN_BYTES, Properties};
use crate::links;

pub const MAX_VAULT_UPLOAD: i64 = 2 << 30;
const MAX_VAULT_ENTRIES: usize = 100_000;
const MAX_VAULT_EXPANDED: u64 = 8 << 30;
const MAX_VAULT_ENTRY: u64 = 512 << 20;

fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultEntry {
    #[serde(skip_serializing_if = "is_false")]
    pub duplicate: bool,
    pub indexed_aliases: Option<Vec<String>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub original_title: String,
    pub source: String,
    pub path: String,
    pub kind: String,
    pub hash: String,
    pub size: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub tags: Vec<String>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub existing_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_id: Option<Uuid>,
    #[serde(skip_serializing_if = "is_false")]
    pub renamed: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub conflict: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub daily: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "is_false")]
    pub unsupported: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultPlan {
    #[serde(skip_serializing_if = "is_false")]
    pub prepared: bool,
    #[serde(deserialize_with = "null_default")]
    pub entries: Vec<VaultEntry>,
    pub notes: i64,
    pub attachments: i64,
    pub resolved: i64,
    #[serde(deserialize_with = "null_default")]
    pub unresolved: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub folders: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub tags: Vec<String>,
}

pub(crate) fn safe_vault_path(name: &str) -> bool {
    if name.len() > 4096
        || name.contains('\0')
        || name.contains('\\')
        || name.starts_with('/')
        || name.split('/').next().unwrap_or("").contains(':')
    {
        return false;
    }
    !name.split('/').any(|seg| seg == ".." || seg == ".")
}

pub(crate) fn ignored_vault_path(name: &str) -> bool {
    name.split('/')
        .any(|seg| seg.starts_with('.') || seg == "__MACOSX")
}

fn strip_ext(name: &str) -> &str {
    &name[..name.len() - go_path_ext(name).len()]
}

pub(crate) fn import_path(name: &str, folder: &str) -> String {
    let name = strip_ext(name);
    let joined = format!("{}/{}", folder.trim_matches('/'), name);
    let mut clean: Vec<String> = Vec::new();
    for seg in joined.split('/') {
        let mapped: String = seg
            .chars()
            .map(|r| {
                if "[]#|^\\".contains(r) || (r as u32) < 32 {
                    ' '
                } else {
                    r
                }
            })
            .collect();
        let seg = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
        if !seg.is_empty() && seg != "." && seg != ".." {
            clean.push(seg);
        }
    }
    if clean.is_empty() {
        clean.push("Untitled".to_owned());
    }
    if clean[0].eq_ignore_ascii_case("agents")
        || (clean.len() > 1
            && clean[0].eq_ignore_ascii_case("Patterns")
            && clean[1].eq_ignore_ascii_case("Proposed"))
    {
        clean.insert(0, "Imported".to_owned());
    }
    if clean.len() > 9 {
        let tail = clean[8..].join(" - ");
        clean.truncate(8);
        clean.push(tail);
    }
    let p = clean.join("/");
    if p.chars().count() > 280 {
        let sum = Sha256::digest(p.as_bytes());
        let head: String = p.chars().take(260).collect();
        let hex: String = sum[..8].iter().map(|b| format!("{b:02x}")).collect();
        return format!("{head} {hex}");
    }
    p
}

pub(crate) fn read_zip_note<R: Read + Seek>(
    z: &mut ZipArchive<R>,
    i: usize,
) -> Result<(String, Properties), String> {
    let f = z.by_index(i).map_err(|e| e.to_string())?;
    if f.size() > MAX_MARKDOWN_BYTES as u64 {
        return Err("note exceeds 2 MB".to_owned());
    }
    let mut data = Vec::new();
    f.take(MAX_MARKDOWN_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > MAX_MARKDOWN_BYTES {
        return Err("note exceeds 2 MB".to_owned());
    }
    split_frontmatter(&String::from_utf8_lossy(&data)).map_err(|e| match e {
        AppError::Invalid { message, .. } => message,
        other => other.to_string(),
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The directory part of a slash-separated path.
pub(crate) fn go_path_dir(p: &str) -> String {
    match p.rfind('/') {
        None => ".".to_owned(),
        Some(i) => {
            let d = go_clean(&p[..=i]);
            if d.is_empty() { ".".to_owned() } else { d }
        }
    }
}

/// Cleans a slash-separated path (collapses `.`, `..` and repeated slashes).
pub(crate) fn go_clean(p: &str) -> String {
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
    let j = out.join("/");
    match (rooted, j.is_empty()) {
        (true, _) => format!("/{j}"),
        (false, true) => ".".to_owned(),
        _ => j,
    }
}

fn go_join(a: &str, b: &str) -> String {
    if a.is_empty() && b.is_empty() {
        return String::new();
    }
    go_clean(&format!("{a}/{b}"))
}

#[allow(clippy::expect_used)]
static DAILY_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|/)(?:daily|daily notes|journal)/\d{4}-\d{2}-\d{2}\.md$")
        .expect("daily file regex")
});

pub(crate) fn is_daily_file(name: &str) -> bool {
    DAILY_FILE.is_match(name)
}

/// Validates the entire directory before opening any content. No archive
/// member is ever extracted to a filesystem path or rendered.
pub fn plan_vault<R: Read + Seek>(
    z: &mut ZipArchive<R>,
    folder: &str,
) -> Result<VaultPlan, AppError> {
    let mut out = VaultPlan::default();
    if z.len() > MAX_VAULT_ENTRIES {
        return Err(AppError::invalid("file", "archive has too many entries"));
    }
    struct Meta {
        name: String,
        is_dir: bool,
        size: u64,
        csize: u64,
    }
    let mut metas = Vec::with_capacity(z.len());
    for i in 0..z.len() {
        let f = z
            .by_index_raw(i)
            .map_err(|e| AppError::invalid("file", e.to_string()))?;
        let name = member_name(&f);
        metas.push(Meta {
            is_dir: name.ends_with('/'),
            size: f.size(),
            csize: f.compressed_size(),
            name,
        });
    }
    let mut expanded: u64 = 0;
    let mut seen: HashSet<String> = HashSet::new();
    let mut prefix = String::new();
    let mut wrapped = true;
    for f in &metas {
        if !safe_vault_path(&f.name) {
            return Err(AppError::invalid(
                "file",
                format!("unsafe archive path {:?}", f.name),
            ));
        }
        if !seen.insert(f.name.to_lowercase()) {
            return Err(AppError::invalid(
                "file",
                format!("duplicate archive path {:?}", f.name),
            ));
        }
        if f.size > MAX_VAULT_ENTRY || f.size > MAX_VAULT_EXPANDED - expanded {
            return Err(AppError::invalid(
                "file",
                "archive expands beyond the allowed size",
            ));
        }
        expanded += f.size;
        if f.size > 1 << 20 && (f.csize == 0 || f.size / f.csize.max(1) > 1000) {
            return Err(AppError::invalid("file", "excessive compression ratio"));
        }
        if f.is_dir || ignored_vault_path(&f.name) {
            continue;
        }
        let (first, has_slash) = match f.name.split_once('/') {
            Some((a, _)) => (a, true),
            None => (f.name.as_str(), false),
        };
        if !has_slash {
            wrapped = false;
        }
        if prefix.is_empty() {
            prefix = first.to_owned();
        } else if prefix != first {
            wrapped = false;
        }
    }
    if !folder.is_empty() {
        artifacts::valid_note_path(&format!("{}/placeholder", folder.trim_matches('/')))?;
    }
    let mut paths: HashSet<String> = HashSet::new();
    let mut bodies: Vec<(String, String)> = Vec::new();
    let mut tags: BTreeSet<String> = BTreeSet::new();
    let mut folders: BTreeSet<String> = BTreeSet::new();
    for (i, f) in metas.iter().enumerate() {
        if f.is_dir || ignored_vault_path(&f.name) {
            continue;
        }
        let source: &str = if wrapped {
            f.name
                .strip_prefix(&format!("{prefix}/"))
                .unwrap_or(&f.name)
        } else {
            &f.name
        };
        let kind = if go_path_ext(source).eq_ignore_ascii_case(".md")
            && !source.to_lowercase().ends_with(".excalidraw.md")
        {
            "note"
        } else {
            "attachment"
        };
        let mut entry = VaultEntry {
            source: f.name.clone(),
            path: import_path(source, folder),
            kind: kind.to_owned(),
            size: f.size,
            ..VaultEntry::default()
        };
        if kind == "note" {
            let (body, props) = match read_zip_note(z, i) {
                Ok(v) => v,
                Err(e) => {
                    entry.error = e;
                    out.entries.push(entry);
                    continue;
                }
            };
            entry.title = links::title_of(strip_ext(source)).to_owned();
            if let Some(t) = props.get("title").and_then(|v| v.as_str()) {
                entry.title = t.to_owned();
            }
            if entry.title.chars().count() > 200 {
                entry.original_title = entry.title.clone();
                entry.title = entry.title.chars().take(200).collect();
            }
            entry.aliases = artifacts::string_list(props.get("aliases")).unwrap_or_default();
            entry.tags = artifacts::tags(&props, &body);
            for key in ["vesper_id", "lazyagents_id"] {
                if entry.export_id.is_none()
                    && let Some(id) = props.get(key).and_then(|v| v.as_str())
                    && let Ok(parsed) = Uuid::parse_str(id)
                {
                    entry.export_id = Some(parsed);
                }
            }
            entry.hash = hex(&Sha256::digest(body.as_bytes()));
            let base = entry.path.clone();
            let mut n = 2;
            while paths.contains(&entry.path.to_lowercase()) {
                entry.path = format!("{base} {n}");
                n += 1;
            }
            paths.insert(entry.path.to_lowercase());
            let want = format!("{}/{}", folder.trim_matches('/'), strip_ext(source));
            entry.renamed = entry.path != want.trim_matches('/');
            entry.daily = is_daily_file(source);
            bodies.push((f.name.clone(), body));
            out.notes += 1;
        } else {
            let mut h = Sha256::new();
            let mut n: u64 = 0;
            let res = z.by_index(i).map_err(|e| e.to_string()).and_then(|rc| {
                let mut rc = rc.take(MAX_VAULT_ENTRY + 1);
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let k = rc.read(&mut buf).map_err(|e| e.to_string())?;
                    if k == 0 {
                        return Ok(());
                    }
                    h.update(&buf[..k]);
                    n += k as u64;
                }
            });
            match res {
                Err(_) => {
                    entry.error = "attachment is corrupt or exceeds size limit".to_owned();
                }
                Ok(()) if n != f.size => {
                    entry.error = "attachment is corrupt or exceeds size limit".to_owned();
                }
                Ok(()) => entry.hash = hex(&h.finalize()),
            }
            let ext = go_path_ext(source).to_lowercase();
            entry.unsupported =
                ext == ".canvas" || ext == ".base" || source.to_lowercase().contains("excalidraw");
            out.attachments += 1;
        }
        for tag in &entry.tags {
            tags.insert(tag.clone());
        }
        let dir = go_path_dir(source);
        if dir != "." {
            folders.insert(dir);
        }
        out.entries.push(entry);
    }
    let resolver = VaultResolver::new(&out.entries);
    let mut resolved = 0;
    let mut unresolved = Vec::new();
    for (name, body) in &bodies {
        for r in links::parse(body) {
            if r.target.is_empty() {
                continue;
            }
            if resolver.resolve(name, &r.target).is_some() {
                resolved += 1;
            } else {
                unresolved.push(r.target);
            }
        }
    }
    drop(resolver);
    out.resolved = resolved;
    out.unresolved = unresolved;
    out.tags = tags.into_iter().collect();
    out.folders = folders.into_iter().collect();
    Ok(out)
}

fn eq_fold(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub(crate) fn vault_base(e: &VaultEntry) -> String {
    let name = go_path_base(&e.source);
    if e.kind == "note" {
        strip_ext(name).to_owned()
    } else {
        name.to_owned()
    }
}

/// Resolves a link target written in a vault to one of its entries.
pub(crate) struct VaultResolver<'a> {
    sorted: Vec<&'a VaultEntry>,
}

impl<'a> VaultResolver<'a> {
    pub(crate) fn new(entries: &'a [VaultEntry]) -> Self {
        let mut sorted: Vec<&VaultEntry> = entries.iter().collect();
        sorted.sort_by(|a, b| {
            a.source
                .len()
                .cmp(&b.source.len())
                .then_with(|| a.source.cmp(&b.source))
        });
        Self { sorted }
    }

    pub(crate) fn resolve(&self, from: &str, target: &str) -> Option<&'a VaultEntry> {
        let decoded = percent_decode(target);
        let mut target = decoded.as_deref().unwrap_or(target);
        target = target.strip_prefix("./").unwrap_or(target);
        target = target.strip_suffix(".md").unwrap_or(target);
        let rel = go_join(&go_path_dir(from), target);
        let rel = rel.strip_suffix(".md").unwrap_or(&rel);
        for e in &self.sorted {
            if !e.error.is_empty() {
                continue;
            }
            let name = if e.kind == "note" {
                strip_ext(&e.source)
            } else {
                e.source.as_str()
            };
            if eq_fold(name, target) || eq_fold(&e.path, target) || eq_fold(name, rel) {
                return Some(e);
            }
        }
        let tb = go_path_base(target);
        if let Some(e) = self
            .sorted
            .iter()
            .find(|e| e.error.is_empty() && eq_fold(&vault_base(e), tb))
        {
            return Some(e);
        }
        self.sorted
            .iter()
            .find(|e| e.error.is_empty() && e.aliases.iter().any(|a| eq_fold(a, target)))
            .copied()
    }
}

#[allow(clippy::expect_used)]
pub(crate) static MARKDOWN_FILE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(!?)\[([^\]\n]*)\]\(([^)\n]+)\)").expect("markdown file link regex")
});

#[allow(clippy::expect_used)]
static VAULT_INLINE_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`+[^`\n]*`+").expect("inline code regex"));

pub(crate) fn rewrite_vault_links(
    body: &str,
    source: &str,
    entries: &[VaultEntry],
    assets: &HashMap<String, String>,
) -> String {
    let resolver = VaultResolver::new(entries);
    let refs = links::parse(body);
    let mut lines: Vec<String> = body.split('\n').map(str::to_owned).collect();
    // Reverse offsets within each line, so earlier replacements keep their spans.
    for r in refs.iter().rev() {
        if r.target.is_empty() {
            continue;
        }
        let Some(e) = resolver.resolve(source, &r.target) else {
            continue;
        };
        let mut target = if e.kind == "attachment" {
            match assets.get(&e.source) {
                Some(t) => t.clone(),
                None => continue,
            }
        } else {
            e.path.clone()
        };
        if !r.anchor.is_empty() {
            target.push('#');
            target.push_str(&r.anchor);
        }
        if !r.display.is_empty() {
            target.push('|');
            target.push_str(&r.display);
        }
        let mut replacement = format!("[[{target}]]");
        if r.embed {
            replacement.insert(0, '!');
        }
        if let Some(line) = lines.get_mut(r.line) {
            line.replace_range(r.start..r.end, &replacement);
        }
    }
    let mut fenced = String::new();
    for line in &mut lines {
        let trim = line.trim();
        if trim.starts_with("```") || trim.starts_with("~~~") {
            let marker = &trim[..3];
            if fenced.is_empty() {
                fenced = marker.to_owned();
            } else if fenced == marker {
                fenced.clear();
            }
            continue;
        }
        if !fenced.is_empty() {
            continue;
        }
        *line = rewrite_markdown_file_refs(line, |raw| {
            let Some(m) = MARKDOWN_FILE_LINK.captures(raw) else {
                return raw.to_owned();
            };
            let m3 = &m[3];
            let (target, anchor) = m3.split_once('#').unwrap_or((m3, ""));
            if target.contains(':') || target.starts_with("//") {
                return raw.to_owned();
            }
            let Some(e) = resolver.resolve(source, target) else {
                return raw.to_owned();
            };
            let mut dest = if e.kind == "attachment" {
                match assets.get(&e.source) {
                    Some(t) => t.clone(),
                    None => return raw.to_owned(),
                }
            } else {
                e.path.clone()
            };
            if !anchor.is_empty() {
                dest.push('#');
                dest.push_str(anchor);
            }
            if !m[2].is_empty() {
                dest.push('|');
                dest.push_str(&m[2]);
            }
            format!("{}[[{}]]", &m[1], dest)
        });
    }
    lines.join("\n")
}

pub(crate) fn rewrite_markdown_file_refs(
    line: &str,
    mut replace: impl FnMut(&str) -> String,
) -> String {
    let masked =
        VAULT_INLINE_CODE.replace_all(line, |c: &regex::Captures<'_>| " ".repeat(c[0].len()));
    let spans: Vec<(usize, usize)> = MARKDOWN_FILE_LINK
        .find_iter(&masked)
        .map(|m| (m.start(), m.end()))
        .collect();
    let mut line = line.to_owned();
    for (s, e) in spans.into_iter().rev() {
        let r = replace(&line[s..e]);
        line.replace_range(s..e, &r);
    }
    line
}
