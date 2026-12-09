//! Design patch operations (port of `server/internal/design/ops.go`).

use std::collections::{HashMap, HashSet};

use rand::RngCore;
use serde_json::{Map, Value};
use vesper_core::error::AppError;

use super::schema::{
    Doc, check_design, children, finish, is_container, links, normalize_doc, pages, parse,
    str_field, validate, walk,
};

/// One `design_patch` op (ADR-designs §3.9): `{op, ...fields, why}`.
pub type Op = Map<String, Value>;

/// Maximum characters for an op's `why`.
pub const MAX_WHY: usize = 280;

/// Mints an opaque id: prefix, underscore, 10 base32 characters.
pub fn new_id(prefix: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut b = [0u8; 10];
    rand::thread_rng().fill_bytes(&mut b);
    let mut out = String::with_capacity(prefix.len() + 1 + 10);
    out.push_str(prefix);
    out.push('_');
    for byte in b {
        out.push(ALPHABET[usize::from(byte) % ALPHABET.len()] as char);
    }
    out
}

fn op_fields(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "add_page" => Some(&["!page", "after"]),
        "set_page" => Some(&["!id", "name", "background"]),
        "remove_page" => Some(&["!id"]),
        "add_node" => Some(&["!parent", "after", "before", "!node"]),
        "set_node" => Some(&["!id", "!fields"]),
        "move_node" => Some(&["!id", "parent", "after", "before", "x", "y"]),
        "remove_node" => Some(&["!id"]),
        "set_text" => Some(&["!id", "paragraphs", "text"]),
        "connect" => Some(&[
            "id",
            "!from",
            "!to",
            "label",
            "route",
            "stroke",
            "stroke_width",
            "dash",
            "start_arrow",
            "end_arrow",
            "from_anchor",
            "to_anchor",
        ]),
        "add_sticky" => Some(&["id", "!page", "!x", "!y", "!text", "color", "author"]),
        "add_link" => Some(&[
            "id",
            "!from",
            "!to",
            "trigger",
            "delay_ms",
            "transition",
            "duration_ms",
        ]),
        "set_link" => Some(&[
            "!id",
            "trigger",
            "delay_ms",
            "transition",
            "duration_ms",
            "from",
            "to",
        ]),
        "remove_link" => Some(&["!id"]),
        "create_component" => Some(&["!id", "name"]),
        "instantiate" => Some(&[
            "id",
            "!component",
            "!parent",
            "!x",
            "!y",
            "after",
            "overrides",
        ]),
        "set_overrides" => Some(&["!id", "!overrides"]),
        "detach" => Some(&["!id"]),
        "set_token" => Some(&["!set", "!name", "!mode", "!value"]),
        "link_ticket" => Some(&["!node", "!ticket"]),
        "unlink_ticket" => Some(&["!node", "!ticket"]),
        _ => None,
    }
}

/// All op names, sorted, for tool descriptions.
pub fn op_names() -> Vec<&'static str> {
    vec![
        "add_link",
        "add_node",
        "add_page",
        "add_sticky",
        "connect",
        "create_component",
        "detach",
        "instantiate",
        "link_ticket",
        "move_node",
        "remove_link",
        "remove_node",
        "remove_page",
        "set_link",
        "set_node",
        "set_overrides",
        "set_page",
        "set_text",
        "set_token",
        "unlink_ticket",
    ]
}

fn op_err(i: usize, msg: impl Into<String>) -> AppError {
    AppError::invalid("ops", format!("op {i}: {}", msg.into()))
}

/// Checks an op's name and fields, and its `why` when `require_why` is true.
pub fn check_op(i: usize, op: &Op, require_why: bool) -> Result<(), AppError> {
    let name = str_field(op, "op");
    let Some(allowed) = op_fields(name) else {
        return Err(op_err(
            i,
            format!("unknown op {name:?}; use one of {}", op_names().join(", ")),
        ));
    };
    let mut known: HashSet<&str> = HashSet::from(["op", "why"]);
    for &f in allowed {
        let (req, fname) = match f.strip_prefix('!') {
            Some(stripped) => (true, stripped),
            None => (false, f),
        };
        known.insert(fname);
        if req && !op.contains_key(fname) {
            return Err(op_err(i, format!("{name} needs {fname}")));
        }
    }
    for k in op.keys() {
        if !known.contains(k.as_str()) {
            return Err(op_err(i, format!("{name} doesn't take {k}")));
        }
    }
    if !str_field(op, "after").is_empty() && !str_field(op, "before").is_empty() {
        return Err(op_err(i, "give after or before, not both"));
    }
    let why = match op.get("why") {
        None => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(op_err(i, "why must be a string")),
    };
    if require_why && why.trim().is_empty() {
        return Err(op_err(
            i,
            "say why: every op needs a short why for the person reviewing it",
        ));
    }
    if why.chars().count() > MAX_WHY {
        return Err(op_err(i, format!("why is at most {MAX_WHY} characters")));
    }
    Ok(())
}

/// Gives every page, node and link an op creates an id where it has none, in place.
pub fn mint_ids(ops: &mut [Op]) {
    fn mint_node(n: &mut Map<String, Value>) {
        if !n.contains_key("id") {
            n.insert("id".into(), Value::String(new_id("n")));
        }
        if let Some(Value::Array(kids)) = n.get_mut("children") {
            for c in kids.iter_mut() {
                if let Some(cm) = c.as_object_mut() {
                    mint_node(cm);
                }
            }
        }
    }
    for op in ops.iter_mut() {
        match str_field(op, "op") {
            "add_page" => {
                if let Some(p) = op.get_mut("page").and_then(Value::as_object_mut) {
                    if !p.contains_key("id") {
                        p.insert("id".into(), Value::String(new_id("p")));
                    }
                    if let Some(Value::Array(kids)) = p.get_mut("children") {
                        for c in kids.iter_mut() {
                            if let Some(cm) = c.as_object_mut() {
                                mint_node(cm);
                            }
                        }
                    }
                }
            }
            "add_node" => {
                if let Some(n) = op.get_mut("node").and_then(Value::as_object_mut) {
                    mint_node(n);
                }
            }
            "connect" | "add_sticky" | "instantiate" => {
                if !op.contains_key("id") {
                    op.insert("id".into(), Value::String(new_id("n")));
                }
            }
            "add_link" => {
                if !op.contains_key("id") {
                    op.insert("id".into(), Value::String(new_id("k")));
                }
            }
            _ => {}
        }
    }
}

/// Lists the ids an op adds.
pub fn creates(op: &Op) -> Vec<String> {
    fn collect(n: &Map<String, Value>, out: &mut Vec<String>) {
        if let Some(id) = n.get("id").and_then(Value::as_str) {
            out.push(id.to_owned());
        }
        for c in children(n) {
            collect(c, out);
        }
    }
    let mut out = Vec::new();
    match str_field(op, "op") {
        "add_page" | "add_node" => {
            let key = if str_field(op, "op") == "add_node" {
                "node"
            } else {
                "page"
            };
            if let Some(n) = op.get(key).and_then(Value::as_object) {
                collect(n, &mut out);
            }
        }
        "connect" | "add_sticky" | "instantiate" | "add_link" => {
            if let Some(id) = op.get("id").and_then(Value::as_str) {
                out.push(id.to_owned());
            }
        }
        _ => {}
    }
    out
}

/// Lists the node each op is about, in op order and without repeats.
pub fn touches(ops: &[Op]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: &str| -> bool {
        if !s.starts_with("n_") {
            return false;
        }
        if !out.iter().any(|x| x == s) {
            out.push(s.to_owned());
        }
        true
    };
    for op in ops {
        let created = creates(op);
        if let Some(first) = created.first()
            && add(first)
        {
            continue;
        }
        for k in ["id", "node", "from"] {
            if let Some(s) = op.get(k).and_then(Value::as_str)
                && add(s)
            {
                break;
            }
        }
    }
    out
}

fn refs(op: &Op) -> Vec<String> {
    let created = creates(op);
    let mut out = Vec::new();
    for k in [
        "id",
        "parent",
        "after",
        "before",
        "page",
        "from",
        "to",
        "component",
        "node",
    ] {
        if let Some(s) = op.get(k).and_then(Value::as_str)
            && !created.iter().any(|c| c == s)
        {
            out.push(s.to_owned());
        }
    }
    out
}

/// For each op, lists which earlier ops create something it refers to.
pub fn deps(ops: &[Op]) -> Vec<Vec<usize>> {
    let mut by: HashMap<String, usize> = HashMap::new();
    let mut out = vec![Vec::new(); ops.len()];
    for (j, op) in ops.iter().enumerate() {
        for r in refs(op) {
            if let Some(&i) = by.get(&r)
                && !out[j].contains(&i)
            {
                out[j].push(i);
            }
        }
        for id in creates(op) {
            by.insert(id, j);
        }
    }
    out
}

/// Runs ops in order on a body and returns the normalised result.
pub fn apply(body: &str, ops: &[Op]) -> Result<String, AppError> {
    let mut d = parse(body)?;
    let mut ops = ops.to_vec();
    mint_ids(&mut ops);
    for (i, op) in ops.iter().enumerate() {
        check_op(i, op, false)?;
        apply_op(&mut d, op).map_err(|e| op_err(i, e))?;
        normalize_doc(&mut d);
        if let Err(err) = check_design(&d) {
            let msg = err.to_string();
            let trimmed = msg.strip_prefix("body: ").unwrap_or(&msg);
            return Err(op_err(i, trimmed));
        }
    }
    finish(&mut d).map_err(|err| {
        let msg = err.to_string();
        let trimmed = msg.strip_prefix("body: ").unwrap_or(&msg);
        AppError::invalid("ops", format!("the result isn't a valid design: {trimmed}"))
    })
}

/// Applies ops together when they still apply; otherwise one by one, skipping any
/// op that no longer applies. Returns the result and per-op applied flags.
pub fn apply_each(body: &str, ops: &[Op]) -> Result<(String, Vec<bool>), AppError> {
    let mut d = parse(body)?;
    let mut ok = vec![false; ops.len()];
    if let Ok(out) = apply(body, ops) {
        ok.fill(true);
        return Ok((out, ok));
    }
    for (i, op) in ops.iter().enumerate() {
        let mut next = d.clone();
        if check_op(i, op, false).is_err() || apply_op(&mut next, op).is_err() {
            continue;
        }
        normalize_doc(&mut next);
        if validate(&next).is_err() {
            continue;
        }
        d = next;
        ok[i] = true;
    }
    let out = finish(&mut d)?;
    Ok((out, ok))
}

// ---- tree path navigation ----

/// Path to a holder (a page when `indices` is empty, or a container node).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HolderPath {
    pub page_idx: usize,
    pub indices: Vec<usize>,
}

/// Path to a node (its holder plus its index in `holder.children`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodePath {
    pub holder: HolderPath,
    pub child_idx: usize,
}

pub(crate) fn find_page_idx(d: &Doc, id: &str) -> Option<usize> {
    pages(d).iter().position(|p| str_field(p, "id") == id)
}

pub(crate) fn find_node_path(d: &Doc, id: &str) -> Option<NodePath> {
    fn visit(
        holder: &Map<String, Value>,
        page_idx: usize,
        prefix: &mut Vec<usize>,
        id: &str,
    ) -> Option<NodePath> {
        for (i, c) in children(holder).into_iter().enumerate() {
            if str_field(c, "id") == id {
                return Some(NodePath {
                    holder: HolderPath {
                        page_idx,
                        indices: prefix.clone(),
                    },
                    child_idx: i,
                });
            }
            prefix.push(i);
            if let Some(found) = visit(c, page_idx, prefix, id) {
                return Some(found);
            }
            prefix.pop();
        }
        None
    }
    for (pi, p) in pages(d).into_iter().enumerate() {
        let mut prefix = Vec::new();
        if let Some(found) = visit(p, pi, &mut prefix, id) {
            return Some(found);
        }
    }
    None
}

fn holder_ref<'a>(d: &'a Doc, path: &HolderPath) -> Option<&'a Map<String, Value>> {
    let mut cur = d.get("pages")?.as_array()?.get(path.page_idx)?.as_object()?;
    for &idx in &path.indices {
        cur = cur.get("children")?.as_array()?.get(idx)?.as_object()?;
    }
    Some(cur)
}

fn holder_mut<'a>(d: &'a mut Doc, path: &HolderPath) -> Option<&'a mut Map<String, Value>> {
    let mut cur = d
        .get_mut("pages")?
        .as_array_mut()?
        .get_mut(path.page_idx)?
        .as_object_mut()?;
    for &idx in &path.indices {
        cur = cur
            .get_mut("children")?
            .as_array_mut()?
            .get_mut(idx)?
            .as_object_mut()?;
    }
    Some(cur)
}

pub(crate) fn node_ref<'a>(d: &'a Doc, path: &NodePath) -> Option<&'a Map<String, Value>> {
    holder_ref(d, &path.holder)?
        .get("children")?
        .as_array()?
        .get(path.child_idx)?
        .as_object()
}

fn node_mut<'a>(d: &'a mut Doc, path: &NodePath) -> Option<&'a mut Map<String, Value>> {
    holder_mut(d, &path.holder)?
        .get_mut("children")?
        .as_array_mut()?
        .get_mut(path.child_idx)?
        .as_object_mut()
}

fn holder_path_of(d: &Doc, id: &str) -> Result<HolderPath, String> {
    if let Some(pi) = find_page_idx(d, id) {
        return Ok(HolderPath {
            page_idx: pi,
            indices: Vec::new(),
        });
    }
    let Some(np) = find_node_path(d, id) else {
        return Err(format!("{id} doesn't exist"));
    };
    let n = node_ref(d, &np).ok_or_else(|| format!("{id} doesn't exist"))?;
    let t = str_field(n, "type");
    if !is_container(t) {
        return Err(format!("{id} is a {t}, which can't hold children"));
    }
    let mut indices = np.holder.indices;
    indices.push(np.child_idx);
    Ok(HolderPath {
        page_idx: np.holder.page_idx,
        indices,
    })
}

fn insert_child(
    holder: &mut Map<String, Value>,
    node: Value,
    after: &str,
    before: &str,
) -> Result<(), String> {
    let hid = str_field(holder, "id").to_owned();
    let kids = holder
        .entry("children")
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(arr) = kids.as_array_mut() else {
        return Err(format!("{hid}: children must be a list"));
    };
    let idx_of = |arr: &[Value], id: &str| -> Option<usize> {
        arr.iter()
            .position(|c| c.as_object().is_some_and(|m| str_field(m, "id") == id))
    };
    let at = if !after.is_empty() {
        let Some(pos) = idx_of(arr, after) else {
            return Err(format!("after: {after} isn't a child of {hid}"));
        };
        pos + 1
    } else if !before.is_empty() {
        let Some(pos) = idx_of(arr, before) else {
            return Err(format!("before: {before} isn't a child of {hid}"));
        };
        pos
    } else {
        arr.len()
    };
    arr.insert(at, node);
    Ok(())
}

fn subtree_ids(n: &Map<String, Value>, into: &mut HashSet<String>) {
    into.insert(str_field(n, "id").to_owned());
    for c in children(n) {
        subtree_ids(c, into);
    }
}

fn prune(d: &mut Doc, gone: &HashSet<String>) {
    fn visit(holder: &mut Map<String, Value>, gone: &HashSet<String>) {
        if let Some(Value::Array(kids)) = holder.get_mut("children") {
            let mut kept = Vec::with_capacity(kids.len());
            for mut c in kids.drain(..) {
                if let Some(m) = c.as_object_mut() {
                    if str_field(m, "type") == "connector" {
                        let from_node = m
                            .get("from")
                            .and_then(Value::as_object)
                            .map(|e| str_field(e, "node"))
                            .unwrap_or("");
                        let to_node = m
                            .get("to")
                            .and_then(Value::as_object)
                            .map(|e| str_field(e, "node"))
                            .unwrap_or("");
                        if gone.contains(from_node) || gone.contains(to_node) {
                            continue;
                        }
                    }
                    if let Some(Value::Object(ov)) = m.get_mut("overrides") {
                        ov.retain(|k, _| !gone.contains(k));
                        if ov.is_empty() {
                            m.remove("overrides");
                        }
                    }
                    visit(m, gone);
                }
                kept.push(c);
            }
            *kids = kept;
        }
    }
    if let Some(Value::Array(ps)) = d.get_mut("pages") {
        for p in ps.iter_mut() {
            if let Some(pm) = p.as_object_mut() {
                visit(pm, gone);
            }
        }
    }
    if let Some(Value::Array(ls)) = d.get_mut("links") {
        ls.retain(|l| {
            let Some(m) = l.as_object() else { return true };
            !gone.contains(str_field(m, "from")) && !gone.contains(str_field(m, "to"))
        });
    }
}

fn lowest_container(d: &Doc, a: &str, b: &str) -> Result<HolderPath, String> {
    let pa = find_node_path(d, a).ok_or_else(|| format!("{a} doesn't exist"))?;
    let pb = find_node_path(d, b).ok_or_else(|| format!("{b} doesn't exist"))?;
    if pa.holder.page_idx != pb.holder.page_idx {
        return Err(format!("{a} and {b} are on different pages"));
    }
    let page_idx = pa.holder.page_idx;
    let mut common = Vec::new();
    for (&ia, &ib) in pa.holder.indices.iter().zip(pb.holder.indices.iter()) {
        if ia != ib {
            break;
        }
        let mut candidate = common.clone();
        candidate.push(ia);
        let hp = HolderPath {
            page_idx,
            indices: candidate.clone(),
        };
        if let Some(h) = holder_ref(d, &hp)
            && str_field(h, "type") == "group"
        {
            break;
        }
        common = candidate;
    }
    Ok(HolderPath {
        page_idx,
        indices: common,
    })
}

pub(crate) fn apply_op(d: &mut Doc, op: &Op) -> Result<(), String> {
    match str_field(op, "op") {
        "add_page" => {
            let mut p = op
                .get("page")
                .and_then(Value::as_object)
                .ok_or_else(|| "page must be an object".to_owned())?
                .clone();
            if !p.contains_key("children") {
                p.insert("children".into(), Value::Array(Vec::new()));
            }
            if !p.contains_key("id") {
                p.insert("id".into(), Value::String(new_id("p")));
            }
            let after = str_field(op, "after");
            let at = if !after.is_empty() {
                let Some(i) = find_page_idx(d, after) else {
                    return Err(format!("after: page {after} doesn't exist"));
                };
                i + 1
            } else {
                d.get("pages").and_then(Value::as_array).map_or(0, Vec::len)
            };
            let list = d
                .entry("pages")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = list.as_array_mut() {
                arr.insert(at, Value::Object(p));
            }
        }
        "set_page" => {
            let id = str_field(op, "id");
            let Some(pi) = find_page_idx(d, id) else {
                return Err(format!("page {id} doesn't exist"));
            };
            if let Some(p) = d
                .get_mut("pages")
                .and_then(Value::as_array_mut)
                .and_then(|a| a.get_mut(pi))
                .and_then(Value::as_object_mut)
            {
                for k in ["name", "background"] {
                    if let Some(v) = op.get(k) {
                        if v.is_null() {
                            p.remove(k);
                        } else {
                            p.insert(k.into(), v.clone());
                        }
                    }
                }
            }
        }
        "remove_page" => {
            let id = str_field(op, "id");
            let Some(pi) = find_page_idx(d, id) else {
                return Err(format!("page {id} doesn't exist"));
            };
            if pages(d).len() == 1 {
                return Err("a design keeps at least one page".into());
            }
            let mut gone = HashSet::new();
            if let Some(p) = pages(d).get(pi) {
                for c in children(p) {
                    subtree_ids(c, &mut gone);
                }
            }
            if let Some(Value::Array(ps)) = d.get_mut("pages") {
                ps.remove(pi);
            }
            prune(d, &gone);
        }
        "add_node" => {
            let n = op
                .get("node")
                .and_then(Value::as_object)
                .ok_or_else(|| "node must be an object".to_owned())?
                .clone();
            let hp = holder_path_of(d, str_field(op, "parent"))?;
            let holder = holder_mut(d, &hp).ok_or_else(|| "parent doesn't exist".to_owned())?;
            insert_child(
                holder,
                Value::Object(n),
                str_field(op, "after"),
                str_field(op, "before"),
            )?;
        }
        "set_node" => {
            let id = str_field(op, "id");
            let Some(np) = find_node_path(d, id) else {
                return Err(format!("{id} doesn't exist"));
            };
            let fs = op
                .get("fields")
                .and_then(Value::as_object)
                .ok_or_else(|| "fields must be an object".to_owned())?;
            for k in fs.keys() {
                if matches!(k.as_str(), "id" | "type" | "children" | "paragraphs") {
                    return Err(format!("set_node can't change {k}"));
                }
            }
            if let Some(n) = node_mut(d, &np) {
                for (k, v) in fs {
                    if v.is_null() {
                        n.remove(k);
                    } else {
                        n.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        "move_node" => {
            let id = str_field(op, "id");
            let Some(np) = find_node_path(d, id) else {
                return Err(format!("{id} doesn't exist"));
            };
            if let Some(n) = node_mut(d, &np) {
                for k in ["x", "y"] {
                    if let Some(v) = op.get(k) {
                        n.insert(k.into(), v.clone());
                    }
                }
            }
            let mut parent = str_field(op, "parent").to_owned();
            let after = str_field(op, "after");
            let before = str_field(op, "before");
            if parent.is_empty() && after.is_empty() && before.is_empty() {
                return Ok(());
            }
            if parent.is_empty() {
                let (sibling, which) = if !after.is_empty() {
                    (after, "after")
                } else {
                    (before, "before")
                };
                let Some(sl) = find_node_path(d, sibling) else {
                    return Err(format!("{which}: {sibling} doesn't exist"));
                };
                let sh = holder_ref(d, &sl.holder)
                    .ok_or_else(|| format!("{which}: {sibling} doesn't exist"))?;
                parent = str_field(sh, "id").to_owned();
            }
            let mut inside = HashSet::new();
            if let Some(n) = node_ref(d, &np) {
                subtree_ids(n, &mut inside);
            }
            if inside.contains(&parent) {
                return Err(format!("can't move {id} into itself"));
            }
            // Validate parent exists and is container before detaching.
            let _ = holder_path_of(d, &parent)?;
            if after == id || before == id {
                return Ok(());
            }
            let removed = holder_mut(d, &np.holder)
                .and_then(|h| h.get_mut("children"))
                .and_then(Value::as_array_mut)
                .map(|kids| kids.remove(np.child_idx))
                .ok_or_else(|| format!("{id} doesn't exist"))?;
            // Re-resolve holder path after detach since indices may have shifted.
            let hp = holder_path_of(d, &parent)?;
            let holder = holder_mut(d, &hp).ok_or_else(|| format!("{parent} doesn't exist"))?;
            insert_child(holder, removed, after, before)?;
        }
        "remove_node" => {
            let id = str_field(op, "id");
            let Some(np) = find_node_path(d, id) else {
                return Err(format!("{id} doesn't exist"));
            };
            let mut gone = HashSet::new();
            if let Some(n) = node_ref(d, &np) {
                subtree_ids(n, &mut gone);
            }
            if let Some(kids) = holder_mut(d, &np.holder)
                .and_then(|h| h.get_mut("children"))
                .and_then(Value::as_array_mut)
            {
                kids.remove(np.child_idx);
            }
            prune(d, &gone);
        }
        "set_text" => set_text(d, op)?,
        "connect" => {
            let hp = lowest_container(d, str_field(op, "from"), str_field(op, "to"))?;
            let mut n = Map::new();
            if let Some(v) = op.get("id") {
                n.insert("id".into(), v.clone());
            }
            n.insert("type".into(), Value::String("connector".into()));
            let mut from = Map::new();
            if let Some(v) = op.get("from") {
                from.insert("node".into(), v.clone());
            }
            if let Some(v) = op.get("from_anchor") {
                from.insert("anchor".into(), v.clone());
            }
            let mut to = Map::new();
            if let Some(v) = op.get("to") {
                to.insert("node".into(), v.clone());
            }
            if let Some(v) = op.get("to_anchor") {
                to.insert("anchor".into(), v.clone());
            }
            n.insert("from".into(), Value::Object(from));
            n.insert("to".into(), Value::Object(to));
            if !op.contains_key("route") {
                n.insert("route".into(), Value::String("orthogonal".into()));
            }
            for k in [
                "label",
                "route",
                "stroke",
                "stroke_width",
                "dash",
                "start_arrow",
                "end_arrow",
            ] {
                if let Some(v) = op.get(k) {
                    n.insert(k.into(), v.clone());
                }
            }
            if !n.contains_key("end_arrow") {
                n.insert("end_arrow".into(), Value::String("arrow".into()));
            }
            let holder = holder_mut(d, &hp).ok_or_else(|| "container missing".to_owned())?;
            insert_child(holder, Value::Object(n), "", "")?;
        }
        "add_sticky" => {
            let pid = str_field(op, "page");
            let Some(pi) = find_page_idx(d, pid) else {
                return Err(format!("page {pid} doesn't exist"));
            };
            let mut n = Map::new();
            if let Some(v) = op.get("id") {
                n.insert("id".into(), v.clone());
            }
            n.insert("type".into(), Value::String("sticky".into()));
            if let Some(v) = op.get("x") {
                n.insert("x".into(), v.clone());
            }
            if let Some(v) = op.get("y") {
                n.insert("y".into(), v.clone());
            }
            n.insert("w".into(), Value::from(200));
            n.insert("h".into(), Value::from(200));
            if let Some(v) = op.get("text") {
                n.insert("text".into(), v.clone());
            }
            for k in ["color", "author"] {
                if let Some(v) = op.get(k) {
                    n.insert(k.into(), v.clone());
                }
            }
            let hp = HolderPath {
                page_idx: pi,
                indices: Vec::new(),
            };
            let holder = holder_mut(d, &hp).ok_or_else(|| format!("page {pid} doesn't exist"))?;
            insert_child(holder, Value::Object(n), "", "")?;
        }
        "add_link" => {
            let mut l = Map::new();
            if let Some(v) = op.get("id") {
                l.insert("id".into(), v.clone());
            }
            if let Some(v) = op.get("from") {
                l.insert("from".into(), v.clone());
            }
            if let Some(v) = op.get("to") {
                l.insert("to".into(), v.clone());
            }
            l.insert("trigger".into(), Value::String("click".into()));
            l.insert("transition".into(), Value::String("instant".into()));
            for k in ["trigger", "delay_ms", "transition", "duration_ms"] {
                if let Some(v) = op.get(k) {
                    l.insert(k.into(), v.clone());
                }
            }
            let ls = d
                .entry("links")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = ls.as_array_mut() {
                arr.push(Value::Object(l));
            }
        }
        "set_link" | "remove_link" => {
            let id = str_field(op, "id");
            let ls = d
                .entry("links")
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(arr) = ls.as_array_mut() else {
                return Err(format!("link {id} doesn't exist"));
            };
            let Some(i) = arr
                .iter()
                .position(|l| l.as_object().is_some_and(|m| str_field(m, "id") == id))
            else {
                return Err(format!("link {id} doesn't exist"));
            };
            if str_field(op, "op") == "remove_link" {
                arr.remove(i);
                return Ok(());
            }
            if let Some(l) = arr.get_mut(i).and_then(Value::as_object_mut) {
                for k in ["trigger", "delay_ms", "transition", "duration_ms", "from", "to"] {
                    if let Some(v) = op.get(k) {
                        if v.is_null() {
                            l.remove(k);
                        } else {
                            l.insert(k.into(), v.clone());
                        }
                    }
                }
            }
        }
        "create_component" => {
            let id = str_field(op, "id");
            let Some(np) = find_node_path(d, id) else {
                return Err(format!("{id} doesn't exist"));
            };
            let n = node_mut(d, &np).ok_or_else(|| format!("{id} doesn't exist"))?;
            let t = str_field(n, "type");
            if t != "frame" {
                return Err(format!("{id} is a {t}; only a frame can become a component"));
            }
            n.insert("type".into(), Value::String("component".into()));
            n.remove("preset");
            if let Some(name) = op.get("name") {
                n.insert("name".into(), name.clone());
            }
        }
        "instantiate" => {
            let comp_id = str_field(op, "component");
            let Some(mp) = find_node_path(d, comp_id) else {
                return Err(format!("{comp_id} isn't a component"));
            };
            let (w, h) = {
                let main = node_ref(d, &mp).ok_or_else(|| format!("{comp_id} isn't a component"))?;
                if str_field(main, "type") != "component" {
                    return Err(format!("{comp_id} isn't a component"));
                }
                (
                    main.get("w").cloned().unwrap_or(Value::from(0)),
                    main.get("h").cloned().unwrap_or(Value::from(0)),
                )
            };
            let hp = holder_path_of(d, str_field(op, "parent"))?;
            let mut n = Map::new();
            if let Some(v) = op.get("id") {
                n.insert("id".into(), v.clone());
            }
            n.insert("type".into(), Value::String("instance".into()));
            n.insert("component".into(), Value::String(comp_id.to_owned()));
            if let Some(v) = op.get("x") {
                n.insert("x".into(), v.clone());
            }
            if let Some(v) = op.get("y") {
                n.insert("y".into(), v.clone());
            }
            n.insert("w".into(), w);
            n.insert("h".into(), h);
            if let Some(ov) = op.get("overrides") {
                n.insert("overrides".into(), ov.clone());
            }
            let holder = holder_mut(d, &hp).ok_or_else(|| "parent doesn't exist".to_owned())?;
            insert_child(holder, Value::Object(n), str_field(op, "after"), "")?;
        }
        "set_overrides" => {
            let id = str_field(op, "id");
            let Some(np) = find_node_path(d, id) else {
                return Err(format!("{id} isn't an instance"));
            };
            let n = node_mut(d, &np).ok_or_else(|| format!("{id} isn't an instance"))?;
            if str_field(n, "type") != "instance" {
                return Err(format!("{id} isn't an instance"));
            }
            match op.get("overrides") {
                None | Some(Value::Null) => {
                    n.remove("overrides");
                }
                Some(Value::Object(ov)) if ov.is_empty() => {
                    n.remove("overrides");
                }
                Some(v) => {
                    n.insert("overrides".into(), v.clone());
                }
            }
        }
        "detach" => detach(d, str_field(op, "id"))?,
        "set_token" => set_token(d, op)?,
        "link_ticket" | "unlink_ticket" => {
            let node_id = str_field(op, "node");
            let Some(np) = find_node_path(d, node_id) else {
                return Err(format!("{node_id} doesn't exist"));
            };
            let n = node_mut(d, &np).ok_or_else(|| format!("{node_id} doesn't exist"))?;
            let t = str_field(n, "type");
            if t != "frame" && t != "component" {
                return Err(format!("{node_id} is a {t}; link a frame"));
            }
            let ticket = op.get("ticket").cloned().unwrap_or(Value::Null);
            let mut list = n
                .get("linked_tickets")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let pos = list.iter().position(|x| x == &ticket);
            if str_field(op, "op") == "link_ticket" {
                if pos.is_none() {
                    list.push(ticket);
                }
            } else {
                let Some(idx) = pos else {
                    return Err(format!("{node_id} isn't linked to {ticket}"));
                };
                list.remove(idx);
            }
            if list.is_empty() {
                n.remove("linked_tickets");
            } else {
                n.insert("linked_tickets".into(), Value::Array(list));
            }
        }
        _ => {}
    }
    Ok(())
}

fn set_text(d: &mut Doc, op: &Op) -> Result<(), String> {
    let id = str_field(op, "id");
    let Some(np) = find_node_path(d, id) else {
        return Err(format!("{id} doesn't exist"));
    };
    let has_ps = op.contains_key("paragraphs");
    let text_opt = op.get("text").and_then(Value::as_str);
    let has_text = text_opt.is_some();
    if has_ps == has_text {
        return Err("set_text takes paragraphs or text".into());
    }
    let n = node_mut(d, &np).ok_or_else(|| format!("{id} doesn't exist"))?;
    let t = str_field(n, "type").to_owned();
    if t == "sticky" {
        let Some(text) = text_opt else {
            return Err("a sticky takes plain text".into());
        };
        n.insert("text".into(), Value::String(text.to_owned()));
        return Ok(());
    }
    let target: &mut Map<String, Value> = match t.as_str() {
        "text" => n,
        "shape" => {
            if !n.get("text").is_some_and(Value::is_object) {
                n.insert("text".into(), Value::Object(Map::new()));
            }
            n.get_mut("text")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| "shape text must be an object".to_owned())?
        }
        _ => return Err(format!("{id} is a {t}, which has no text")),
    };
    if let Some(text) = text_opt {
        let mut style = Map::new();
        style.insert("size".into(), Value::from(16));
        if let Some(first_run) = target
            .get("paragraphs")
            .and_then(Value::as_array)
            .and_then(|ps| ps.first())
            .and_then(Value::as_object)
            .and_then(|p| p.get("runs"))
            .and_then(Value::as_array)
            .and_then(|rs| rs.first())
            .and_then(Value::as_object)
        {
            style = first_run.clone();
        }
        let mut out = Vec::new();
        for line in text.split('\n') {
            let mut r = style.clone();
            r.insert("text".into(), Value::String(line.to_owned()));
            let mut p = Map::new();
            p.insert("runs".into(), Value::Array(vec![Value::Object(r)]));
            out.push(Value::Object(p));
        }
        target.insert("paragraphs".into(), Value::Array(out));
    } else if let Some(ps) = op.get("paragraphs") {
        target.insert("paragraphs".into(), ps.clone());
    }
    Ok(())
}

fn detach(d: &mut Doc, id: &str) -> Result<(), String> {
    let Some(np) = find_node_path(d, id) else {
        return Err(format!("{id} isn't an instance"));
    };
    let inst = node_ref(d, &np)
        .ok_or_else(|| format!("{id} isn't an instance"))?
        .clone();
    if str_field(&inst, "type") != "instance" {
        return Err(format!("{id} isn't an instance"));
    }
    let comp_id = str_field(&inst, "component");
    let Some(mp) = find_node_path(d, comp_id) else {
        return Err(format!("its component {comp_id} doesn't exist"));
    };
    let mut copy_main = node_ref(d, &mp)
        .ok_or_else(|| format!("its component {comp_id} doesn't exist"))?
        .clone();
    let ov = inst.get("overrides").and_then(Value::as_object);

    fn remint_node(n: &mut Map<String, Value>, ov: Option<&Map<String, Value>>) {
        let orig_id = str_field(n, "id").to_owned();
        if let Some(o) = ov.and_then(|m| m.get(&orig_id)).and_then(Value::as_object) {
            if let Some(t) = o.get("text").and_then(Value::as_str)
                && let Some(Value::Array(ps)) = n.get_mut("paragraphs")
                && let Some(p0) = ps.first_mut().and_then(Value::as_object_mut)
                && let Some(Value::Array(runs)) = p0.get_mut("runs")
                && let Some(r0) = runs.first_mut().and_then(Value::as_object_mut)
            {
                r0.insert("text".into(), Value::String(t.to_owned()));
                runs.truncate(1);
                ps.truncate(1);
            }
            if let Some(f) = o.get("fill") {
                n.insert("fill".into(), f.clone());
            }
            if let Some(v) = o.get("visible") {
                n.insert("visible".into(), v.clone());
            }
        }
        n.insert("id".into(), Value::String(new_id("n")));
        if let Some(Value::Array(kids)) = n.get_mut("children") {
            for c in kids.iter_mut() {
                if let Some(cm) = c.as_object_mut() {
                    remint_node(cm, ov);
                }
            }
        }
    }

    remint_node(&mut copy_main, ov);
    copy_main.insert("type".into(), Value::String("frame".into()));
    copy_main.insert("id".into(), Value::String(id.to_owned()));
    for k in [
        "x",
        "y",
        "w",
        "h",
        "name",
        "rotation",
        "opacity",
        "visible",
        "locked",
        "sizing",
        "absolute",
        "constraints",
    ] {
        if let Some(v) = inst.get(k) {
            copy_main.insert(k.into(), v.clone());
        } else {
            copy_main.remove(k);
        }
    }
    if let Some(kids) = holder_mut(d, &np.holder)
        .and_then(|h| h.get_mut("children"))
        .and_then(Value::as_array_mut)
        && let Some(slot) = kids.get_mut(np.child_idx)
    {
        *slot = Value::Object(copy_main);
    }
    Ok(())
}

fn set_token(d: &mut Doc, op: &Op) -> Result<(), String> {
    let set_name = str_field(op, "set");
    let Some(s) = d
        .get_mut("token_sets")
        .and_then(Value::as_object_mut)
        .and_then(|sets| sets.get_mut(set_name))
        .and_then(Value::as_object_mut)
    else {
        return Err(format!("token set {set_name} doesn't exist"));
    };
    if let Some(src) = s.get("source")
        && !src.is_null()
    {
        return Err(format!(
            "token set {set_name} is a snapshot of {src}; sync it from the editor instead"
        ));
    }
    let mode = str_field(op, "mode");
    if mode != "dark" && mode != "light" {
        return Err("mode must be dark or light".into());
    }
    let modes = s
        .entry("modes")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(modes_map) = modes.as_object_mut() else {
        return Err("modes must be an object".into());
    };
    let toks = modes_map
        .entry(mode.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(toks_map) = toks.as_object_mut() else {
        return Err("mode tokens must be an object".into());
    };
    let name = str_field(op, "name");
    if op.get("value").is_none_or(Value::is_null) {
        toks_map.remove(name);
        return Ok(());
    }
    let v = str_field(op, "value");
    let (kind, val) = if v.ends_with("px") {
        ("dimension", v.to_owned())
    } else {
        ("color", v.to_uppercase())
    };
    let mut tok = Map::new();
    tok.insert("kind".into(), Value::String(kind.into()));
    tok.insert("value".into(), Value::String(val));
    toks_map.insert(name.to_owned(), Value::Object(tok));
    Ok(())
}

/// Lists each frame's or component's linked tickets.
pub fn frame_links(body: &str) -> HashMap<String, Vec<String>> {
    let Ok(d) = parse(body) else {
        return HashMap::new();
    };
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    walk(&d, |n, _, _, _| {
        if let Some(list) = n.get("linked_tickets").and_then(Value::as_array) {
            let id = str_field(n, "id").to_owned();
            for t in list {
                if let Some(s) = t.as_str() {
                    out.entry(id.clone()).or_default().push(s.to_owned());
                }
            }
        }
    });
    out
}

/// Gives every page, node and link a fresh id and rewrites references, for a copy of a design.
pub fn remint(body: &str) -> Result<String, AppError> {
    let mut d = parse(body)?;
    let mut ids: HashMap<String, String> = HashMap::new();

    if let Some(Value::Array(ps)) = d.get_mut("pages") {
        for p in ps.iter_mut() {
            if let Some(pm) = p.as_object_mut() {
                let old = str_field(pm, "id").to_owned();
                let fresh = new_id("p");
                ids.insert(old, fresh.clone());
                pm.insert("id".into(), Value::String(fresh));
            }
        }
    }

    fn mint_all_nodes(holder: &mut Map<String, Value>, ids: &mut HashMap<String, String>) {
        if let Some(Value::Array(kids)) = holder.get_mut("children") {
            for c in kids.iter_mut() {
                if let Some(cm) = c.as_object_mut() {
                    let old = str_field(cm, "id").to_owned();
                    let fresh = new_id("n");
                    ids.insert(old, fresh.clone());
                    cm.insert("id".into(), Value::String(fresh));
                    mint_all_nodes(cm, ids);
                }
            }
        }
    }

    if let Some(Value::Array(ps)) = d.get_mut("pages") {
        for p in ps.iter_mut() {
            if let Some(pm) = p.as_object_mut() {
                mint_all_nodes(pm, &mut ids);
            }
        }
    }

    fn rewrite_refs(holder: &mut Map<String, Value>, ids: &HashMap<String, String>) {
        if let Some(Value::Array(kids)) = holder.get_mut("children") {
            for c in kids.iter_mut() {
                if let Some(cm) = c.as_object_mut() {
                    if str_field(cm, "type") == "instance" {
                        if let Some(comp) = cm.get("component").and_then(Value::as_str)
                            && let Some(mapped) = ids.get(comp)
                        {
                            cm.insert("component".into(), Value::String(mapped.clone()));
                        }
                        if let Some(ov) = cm.get("overrides").and_then(Value::as_object).cloned() {
                            let mut out = Map::new();
                            for (k, v) in ov {
                                let nk = ids.get(&k).cloned().unwrap_or(k);
                                out.insert(nk, v);
                            }
                            cm.insert("overrides".into(), Value::Object(out));
                        }
                    }
                    if str_field(cm, "type") == "connector" {
                        for end in ["from", "to"] {
                            if let Some(e) = cm.get_mut(end).and_then(Value::as_object_mut)
                                && let Some(node) = e.get("node").and_then(Value::as_str)
                                && let Some(mapped) = ids.get(node)
                            {
                                e.insert("node".into(), Value::String(mapped.clone()));
                            }
                        }
                    }
                    rewrite_refs(cm, ids);
                }
            }
        }
    }

    if let Some(Value::Array(ps)) = d.get_mut("pages") {
        for p in ps.iter_mut() {
            if let Some(pm) = p.as_object_mut() {
                rewrite_refs(pm, &ids);
            }
        }
    }

    if let Some(Value::Array(ls)) = d.get_mut("links") {
        for l in ls.iter_mut() {
            if let Some(lm) = l.as_object_mut() {
                lm.insert("id".into(), Value::String(new_id("k")));
                for k in ["from", "to"] {
                    if let Some(s) = lm.get(k).and_then(Value::as_str)
                        && let Some(mapped) = ids.get(s)
                    {
                        lm.insert(k.into(), Value::String(mapped.clone()));
                    }
                }
            }
        }
    }

    finish(&mut d)
}

/// Counts a design's pages and top-level frames.
pub fn summary(body: &str) -> (usize, usize) {
    let Ok(d) = parse(body) else {
        return (0, 0);
    };
    let mut page_count = 0usize;
    let mut frame_count = 0usize;
    for p in pages(&d) {
        page_count += 1;
        for n in children(p) {
            if str_field(n, "type") == "frame" {
                frame_count += 1;
            }
        }
    }
    (page_count, frame_count)
}

/// Decodes ops from JSON bytes.
pub fn decode_ops(raw: &[u8]) -> Result<Vec<Op>, AppError> {
    serde_json::from_slice(raw)
        .map_err(|_| AppError::invalid("ops", "must be a list of op objects"))
}

pub(crate) fn links_ids(d: &Doc) -> Vec<String> {
    links(d)
        .into_iter()
        .map(|l| str_field(l, "id").to_owned())
        .collect()
}
