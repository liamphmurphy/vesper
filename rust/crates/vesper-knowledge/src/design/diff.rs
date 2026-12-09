//! Net diff between two designs (port of `server/internal/design/diff.go`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use super::ops::{Op, apply, apply_op};
use super::schema::{Doc, children, links, normalize_doc, pages, parse, str_field, walk};

/// Returned when `diff` cannot express the change between two designs as ops
/// that reproduce it exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("design: no net diff reproduces this change")]
pub struct NoNetDiff;

/// Returns ops that turn `before` into `after` (the net change, without intermediate steps).
pub fn diff<F>(before: &str, after: &str, why: Option<F>) -> Result<Vec<Op>, NoNetDiff>
where
    F: Fn(&str) -> String,
{
    let w = parse(before).map_err(|_| NoNetDiff)?;
    let t = parse(after).map_err(|_| NoNetDiff)?;
    for k in ["schema", "mode", "assets", "tokens_ref"] {
        if w.get(k) != t.get(k) {
            return Err(NoNetDiff);
        }
    }
    let mut df = Differ {
        w,
        t,
        why: why.as_ref().map(|f| f as &dyn Fn(&str) -> String),
        ops: Vec::new(),
    };
    df.diff_pages()?;
    df.retyped()?;
    df.place_all()?;
    df.fields()?;
    df.remove_gone()?;
    df.diff_links()?;
    df.tokens()?;
    if df.ops.is_empty() {
        return Ok(Vec::new());
    }
    let got = apply(before, &df.ops).map_err(|_| NoNetDiff)?;
    if !same_design(&got, after) {
        return Err(NoNetDiff);
    }
    Ok(df.ops)
}

struct Differ<'a> {
    w: Doc,
    t: Doc,
    why: Option<&'a dyn Fn(&str) -> String>,
    ops: Vec<Op>,
}

struct Where {
    node: Map<String, Value>,
    holder: String,
}

fn index_doc(d: &Doc) -> HashMap<String, Where> {
    fn visit(h: &Map<String, Value>, out: &mut HashMap<String, Where>) {
        let hid = str_field(h, "id").to_owned();
        for c in children(h) {
            let cid = str_field(c, "id").to_owned();
            if !cid.is_empty() {
                out.insert(
                    cid,
                    Where {
                        node: c.clone(),
                        holder: hid.clone(),
                    },
                );
            }
            visit(c, out);
        }
    }
    let mut out = HashMap::new();
    for p in pages(d) {
        visit(p, &mut out);
    }
    out
}

fn fresh(n: &Map<String, Value>, have: &HashMap<String, Where>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in n {
        if k != "children" {
            out.insert(k.clone(), v.clone());
        }
    }
    if n.contains_key("children") {
        let mut kids = Vec::new();
        for c in children(n) {
            if !have.contains_key(str_field(c, "id")) {
                kids.push(Value::Object(fresh(c, have)));
            }
        }
        out.insert("children".into(), Value::Array(kids));
    }
    out
}

impl Differ<'_> {
    fn emit(&mut self, about: &str, mut op: Op) -> Result<(), NoNetDiff> {
        if let Some(why_fn) = self.why {
            let y = why_fn(about);
            if !y.is_empty() {
                op.insert("why".into(), Value::String(y));
            }
        }
        apply_op(&mut self.w, &op).map_err(|_| NoNetDiff)?;
        normalize_doc(&mut self.w);
        self.ops.push(op);
        Ok(())
    }

    fn diff_pages(&mut self) -> Result<(), NoNetDiff> {
        let have: HashMap<String, Map<String, Value>> = pages(&self.w)
            .into_iter()
            .map(|p| (str_field(p, "id").to_owned(), p.clone()))
            .collect();
        let target_pages: Vec<Map<String, Value>> = pages(&self.t).into_iter().cloned().collect();
        let mut prev = String::new();
        for tp in target_pages {
            let id = str_field(&tp, "id").to_owned();
            if let Some(wp) = have.get(&id) {
                let mut op = Op::new();
                op.insert("op".into(), Value::String("set_page".into()));
                op.insert("id".into(), Value::String(id.clone()));
                for k in ["name", "background"] {
                    if wp.get(k) != tp.get(k) {
                        op.insert(k.into(), tp.get(k).cloned().unwrap_or(Value::Null));
                    }
                }
                if op.len() > 2 {
                    self.emit(&id, op)?;
                }
            } else {
                let have_nodes = index_doc(&self.w);
                let mut op = Op::new();
                op.insert("op".into(), Value::String("add_page".into()));
                op.insert("page".into(), Value::Object(fresh(&tp, &have_nodes)));
                if !prev.is_empty() {
                    op.insert("after".into(), Value::String(prev.clone()));
                }
                self.emit(&id, op)?;
            }
            prev = id;
        }
        Ok(())
    }

    fn retyped(&mut self) -> Result<(), NoNetDiff> {
        let tx = index_doc(&self.t);
        let wx = index_doc(&self.w);
        let mut ids: Vec<String> = wx.keys().cloned().collect();
        ids.sort();
        for id in ids {
            if let Some(tn) = tx.get(&id)
                && wx
                    .get(&id)
                    .is_some_and(|w| w.node.get("type") != tn.node.get("type"))
            {
                if !index_doc(&self.w).contains_key(&id) {
                    continue;
                }
                let mut op = Op::new();
                op.insert("op".into(), Value::String("remove_node".into()));
                op.insert("id".into(), Value::String(id.clone()));
                self.emit(&id, op)?;
            }
        }
        Ok(())
    }

    fn place_all(&mut self) -> Result<(), NoNetDiff> {
        let mut holders: Vec<Map<String, Value>> = pages(&self.t).into_iter().cloned().collect();
        walk(&self.t, |n, _, _, _| {
            if n.contains_key("children") {
                holders.push(n.clone());
            }
        });
        for h in holders {
            self.place(&h)?;
        }
        Ok(())
    }

    fn holder_kids(&self, id: &str) -> Vec<String> {
        for p in pages(&self.w) {
            if str_field(p, "id") == id {
                return children(p)
                    .into_iter()
                    .map(|c| str_field(c, "id").to_owned())
                    .collect();
            }
        }
        if let Some(at) = index_doc(&self.w).get(id) {
            return children(&at.node)
                .into_iter()
                .map(|c| str_field(c, "id").to_owned())
                .collect();
        }
        Vec::new()
    }

    fn place(&mut self, th: &Map<String, Value>) -> Result<(), NoNetDiff> {
        let hid = str_field(th, "id").to_owned();
        let target: Vec<String> = children(th)
            .into_iter()
            .map(|c| str_field(c, "id").to_owned())
            .collect();
        let mut have = index_doc(&self.w);
        let tx = index_doc(&self.t);
        let cur = self.holder_kids(&hid);
        let keep = lcs(&cur, &target);

        let mut next = String::new();
        for id in target.iter().rev() {
            let mut op: Option<Op> = None;
            match have.get(id) {
                None => {
                    if let Some(tn) = tx.get(id) {
                        let mut o = Op::new();
                        o.insert("op".into(), Value::String("add_node".into()));
                        o.insert("parent".into(), Value::String(hid.clone()));
                        o.insert("node".into(), Value::Object(fresh(&tn.node, &have)));
                        op = Some(o);
                    }
                }
                Some(at) if at.holder != hid || !keep.contains(id) => {
                    let mut o = Op::new();
                    o.insert("op".into(), Value::String("move_node".into()));
                    o.insert("id".into(), Value::String(id.clone()));
                    o.insert("parent".into(), Value::String(hid.clone()));
                    op = Some(o);
                }
                Some(_) => {}
            }
            if let Some(mut o) = op {
                if !next.is_empty() {
                    o.insert("before".into(), Value::String(next.clone()));
                }
                self.emit(id, o)?;
                have = index_doc(&self.w);
            }
            next = id.clone();
        }
        Ok(())
    }

    fn fields(&mut self) -> Result<(), NoNetDiff> {
        let tx = index_doc(&self.t);
        let wx = index_doc(&self.w);
        let mut ids: Vec<String> = wx.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let Some(tn) = tx.get(&id) else {
                continue;
            };
            let Some(wn_where) = wx.get(&id) else {
                continue;
            };
            let wn = &wn_where.node;
            let mut text_op: Option<Op> = None;
            let mut skip: HashSet<&str> = HashSet::from(["id", "type", "children"]);
            match str_field(wn, "type") {
                "text" => {
                    skip.insert("paragraphs");
                    if wn.get("paragraphs") != tn.node.get("paragraphs") {
                        let mut o = Op::new();
                        o.insert("op".into(), Value::String("set_text".into()));
                        o.insert("id".into(), Value::String(id.clone()));
                        o.insert(
                            "paragraphs".into(),
                            tn.node.get("paragraphs").cloned().unwrap_or(Value::Null),
                        );
                        text_op = Some(o);
                    }
                }
                "sticky" => {
                    if let Some(s) = tn.node.get("text").and_then(Value::as_str)
                        && wn.get("text").and_then(Value::as_str) != Some(s)
                    {
                        skip.insert("text");
                        let mut o = Op::new();
                        o.insert("op".into(), Value::String("set_text".into()));
                        o.insert("id".into(), Value::String(id.clone()));
                        o.insert("text".into(), Value::String(s.to_owned()));
                        text_op = Some(o);
                    }
                }
                "shape" => {
                    if let (Some(wt), Some(tt)) = (
                        wn.get("text").and_then(Value::as_object),
                        tn.node.get("text").and_then(Value::as_object),
                    ) && wt != tt
                        && same_except(wt, tt, "paragraphs")
                    {
                        skip.insert("text");
                        let mut o = Op::new();
                        o.insert("op".into(), Value::String("set_text".into()));
                        o.insert("id".into(), Value::String(id.clone()));
                        o.insert(
                            "paragraphs".into(),
                            tt.get("paragraphs").cloned().unwrap_or(Value::Null),
                        );
                        text_op = Some(o);
                    }
                }
                _ => {}
            }
            let mut fs = Map::new();
            for k in union_keys(wn, &tn.node) {
                if skip.contains(k.as_str()) || wn.get(&k) == tn.node.get(&k) {
                    continue;
                }
                fs.insert(k.clone(), tn.node.get(&k).cloned().unwrap_or(Value::Null));
            }
            if let Some(o) = text_op {
                self.emit(&id, o)?;
            }
            if fs.is_empty() {
                continue;
            }
            let op = if fs.keys().all(|k| k == "x" || k == "y") {
                let mut o = Op::new();
                o.insert("op".into(), Value::String("move_node".into()));
                o.insert("id".into(), Value::String(id.clone()));
                for (k, v) in fs {
                    o.insert(k, v);
                }
                o
            } else {
                let mut o = Op::new();
                o.insert("op".into(), Value::String("set_node".into()));
                o.insert("id".into(), Value::String(id.clone()));
                o.insert("fields".into(), Value::Object(fs));
                o
            };
            self.emit(&id, op)?;
        }
        Ok(())
    }

    fn diff_links(&mut self) -> Result<(), NoNetDiff> {
        const LINK_FIELDS: &[&str] = &[
            "from",
            "to",
            "trigger",
            "transition",
            "delay_ms",
            "duration_ms",
        ];
        let have: HashMap<String, Map<String, Value>> = links(&self.w)
            .into_iter()
            .map(|l| (str_field(l, "id").to_owned(), l.clone()))
            .collect();
        let target_links: Vec<Map<String, Value>> = links(&self.t).into_iter().cloned().collect();
        let mut want: HashSet<String> = HashSet::new();
        for tl in target_links {
            let id = str_field(&tl, "id").to_owned();
            let from = str_field(&tl, "from").to_owned();
            want.insert(id.clone());
            let Some(wl) = have.get(&id) else {
                let mut op = Op::new();
                op.insert("op".into(), Value::String("add_link".into()));
                op.insert("id".into(), Value::String(id));
                for &k in LINK_FIELDS {
                    if let Some(v) = tl.get(k) {
                        op.insert(k.into(), v.clone());
                    }
                }
                self.emit(&from, op)?;
                continue;
            };
            let mut op = Op::new();
            op.insert("op".into(), Value::String("set_link".into()));
            op.insert("id".into(), Value::String(id));
            for &k in LINK_FIELDS {
                if wl.get(k) != tl.get(k) {
                    op.insert(k.into(), tl.get(k).cloned().unwrap_or(Value::Null));
                }
            }
            if op.len() > 2 {
                self.emit(&from, op)?;
            }
        }
        let current_links: Vec<Map<String, Value>> = links(&self.w).into_iter().cloned().collect();
        for wl in current_links {
            let id = str_field(&wl, "id").to_owned();
            if !want.contains(&id) {
                let from = str_field(&wl, "from").to_owned();
                let mut op = Op::new();
                op.insert("op".into(), Value::String("remove_link".into()));
                op.insert("id".into(), Value::String(id));
                self.emit(&from, op)?;
            }
        }
        Ok(())
    }

    fn tokens(&mut self) -> Result<(), NoNetDiff> {
        let ws = self
            .w
            .get("token_sets")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let ts = self
            .t
            .get("token_sets")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if ws.len() != ts.len() {
            return Err(NoNetDiff);
        }
        let mut names: Vec<String> = ts.keys().cloned().collect();
        names.sort();
        for name in names {
            let Some(wset) = ws.get(&name).and_then(Value::as_object) else {
                return Err(NoNetDiff);
            };
            let Some(tset) = ts.get(&name).and_then(Value::as_object) else {
                return Err(NoNetDiff);
            };
            if !same_except(wset, tset, "modes") {
                return Err(NoNetDiff);
            }
            let wm = wset.get("modes").and_then(Value::as_object);
            let tm = tset.get("modes").and_then(Value::as_object);
            for mode in ["dark", "light"] {
                let empty = Map::new();
                let wt = wm
                    .and_then(|m| m.get(mode))
                    .and_then(Value::as_object)
                    .unwrap_or(&empty);
                let tt = tm
                    .and_then(|m| m.get(mode))
                    .and_then(Value::as_object)
                    .unwrap_or(&empty);
                for tok in union_keys(wt, tt) {
                    if wt.get(&tok) == tt.get(&tok) {
                        continue;
                    }
                    let val = tt
                        .get(&tok)
                        .and_then(Value::as_object)
                        .and_then(|v| v.get("value"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    let mut op = Op::new();
                    op.insert("op".into(), Value::String("set_token".into()));
                    op.insert("set".into(), Value::String(name.clone()));
                    op.insert("name".into(), Value::String(tok));
                    op.insert("mode".into(), Value::String(mode.into()));
                    op.insert("value".into(), val);
                    self.emit("", op)?;
                }
            }
        }
        Ok(())
    }

    fn remove_gone(&mut self) -> Result<(), NoNetDiff> {
        let tx = index_doc(&self.t);
        let mut gone = Vec::new();
        let mut wires = Vec::new();
        walk(&self.w, |n, _, _, _| {
            let id = str_field(n, "id");
            if !tx.contains_key(id) {
                if str_field(n, "type") == "connector" {
                    wires.push(id.to_owned());
                } else {
                    gone.push(id.to_owned());
                }
            }
        });
        gone.extend(wires);
        for id in gone {
            if !index_doc(&self.w).contains_key(&id) {
                continue;
            }
            let mut op = Op::new();
            op.insert("op".into(), Value::String("remove_node".into()));
            op.insert("id".into(), Value::String(id.clone()));
            self.emit(&id, op)?;
        }
        let keep: HashSet<String> = pages(&self.t)
            .into_iter()
            .map(|p| str_field(p, "id").to_owned())
            .collect();
        let w_page_ids: Vec<String> = pages(&self.w)
            .into_iter()
            .map(|p| str_field(p, "id").to_owned())
            .collect();
        for id in w_page_ids {
            if !keep.contains(&id) {
                let mut op = Op::new();
                op.insert("op".into(), Value::String("remove_page".into()));
                op.insert("id".into(), Value::String(id.clone()));
                self.emit(&id, op)?;
            }
        }
        Ok(())
    }
}

fn lcs(a: &[String], b: &[String]) -> HashSet<String> {
    let (m, n) = (a.len(), b.len());
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            if a[i] == b[j] {
                dp[i][j] = dp[i + 1][j + 1] + 1;
            } else {
                dp[i][j] = dp[i + 1][j].max(dp[i][j + 1]);
            }
        }
    }
    let mut out = HashSet::new();
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if a[i] == b[j] {
            out.insert(a[i].clone());
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

fn same_except(a: &Map<String, Value>, b: &Map<String, Value>, skip: &str) -> bool {
    for k in union_keys(a, b) {
        if k != skip && a.get(&k) != b.get(&k) {
            return false;
        }
    }
    true
}

fn union_keys(a: &Map<String, Value>, b: &Map<String, Value>) -> Vec<String> {
    let mut set: HashSet<String> = HashSet::new();
    for k in a.keys().chain(b.keys()) {
        set.insert(k.clone());
    }
    let mut out: Vec<String> = set.into_iter().collect();
    out.sort();
    out
}

fn same_design(a: &str, b: &str) -> bool {
    let (Ok(mut da), Ok(mut db)) = (parse(a), parse(b)) else {
        return false;
    };
    for d in [&mut da, &mut db] {
        if let Some(Value::Array(ls)) = d.get_mut("links") {
            ls.sort_by(|x, y| {
                let ix = x.as_object().map_or("", |m| str_field(m, "id"));
                let iy = y.as_object().map_or("", |m| str_field(m, "id"));
                ix.cmp(iy)
            });
        }
    }
    da == db
}
