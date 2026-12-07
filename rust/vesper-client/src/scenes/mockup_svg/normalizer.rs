//! CSS normalizer (`MockupSVGNormalizer` / `MockupSVGCSS`): rewrites `<style>` rules and `style`
//! attributes into presentation attributes, then removes `<style>`, `class`, and `style`.

use std::collections::{HashMap, HashSet};

use super::MsError;
use super::profile::is_ignored_element;
use super::tree::{MsAttribute, MsNodeKind, Tree, TreeNode};

/// The CSS properties that become presentation attributes, in the order new attributes are
/// appended (`mockupPresentationProps` on the server).
pub(crate) const PRESENTATION_PROPS: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "opacity",
    "color",
    "display",
    "visibility",
    "clip-path",
    "clip-rule",
    "mask",
    "marker-start",
    "marker-mid",
    "marker-end",
    "stop-color",
    "stop-opacity",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-anchor",
    "dominant-baseline",
    "letter-spacing",
    "text-decoration",
];

fn is_presentation_prop(prop: &str) -> bool {
    PRESENTATION_PROPS.contains(&prop)
}

pub(crate) struct CssCascade {
    pub strict: bool,
    pub dropped: Vec<String>,
    order: usize,
}

impl CssCascade {
    pub fn new(strict: bool) -> Self {
        Self {
            strict,
            dropped: Vec::new(),
            order: 0,
        }
    }

    fn reject(&mut self, message: impl Into<String>, dropping: String) -> Result<(), MsError> {
        if self.strict {
            return Err(MsError::Normalize {
                message: message.into(),
            });
        }
        self.drop_label(dropping);
        Ok(())
    }

    fn drop_label(&mut self, label: String) {
        if !self.dropped.contains(&label) {
            self.dropped.push(label);
        }
    }

    /// Applies the cascade to `tree`; returns `false` when it has no CSS to apply.
    pub fn apply(&mut self, tree: &mut Tree) -> Result<bool, MsError> {
        let mut sheets = Vec::new();
        let mut has_class_or_style = false;
        scan(&tree.root, &mut sheets, &mut has_class_or_style);
        if sheets.is_empty() && !has_class_or_style {
            return Ok(false);
        }
        let mut rules = Vec::new();
        for s in sheets {
            rules.extend(self.parse_stylesheet(&s)?);
        }
        let mut chain = Vec::new();
        self.rewrite(&mut tree.root, &rules, &mut chain)?;
        Ok(true)
    }

    fn rewrite(
        &mut self,
        n: &mut TreeNode,
        rules: &[Rule],
        chain: &mut Vec<ElementInfo>,
    ) -> Result<(), MsError> {
        chain.push(ElementInfo {
            local: n.local_name().to_string(),
            id: n.attribute("id").unwrap_or("").to_string(),
            classes: fields(n.attribute("class").unwrap_or("")),
        });
        let result = (|| -> Result<(), MsError> {
            let values = self.cascade(n, chain, rules)?;
            set_attributes(n, &values);
            let mut styles = Vec::new();
            for i in 0..n.children.len() {
                if !n.children[i].is_element() {
                    continue;
                }
                let local = n.children[i].local_name();
                if is_ignored_element(local) {
                    continue;
                }
                if local == "style" {
                    styles.push(i);
                    continue;
                }
                self.rewrite(&mut n.children[i], rules, chain)?;
            }
            for i in styles.into_iter().rev() {
                remove_child(i, n);
            }
            Ok(())
        })();
        chain.pop();
        result
    }

    fn cascade(
        &mut self,
        n: &TreeNode,
        chain: &[ElementInfo],
        rules: &[Rule],
    ) -> Result<HashMap<String, String>, MsError> {
        let mut best: HashMap<String, (Weight, String)> = HashMap::new();
        let mut offer = |d: &Decl, w: Weight| {
            if let Some((cur, _)) = best.get(&d.prop)
                && !cur.less(&w)
            {
                return;
            }
            best.insert(d.prop.clone(), (w, d.value.clone()));
        };
        for r in rules {
            let mut spec: Option<[usize; 3]> = None;
            for s in &r.selectors {
                if s.matches(chain) {
                    let sp = s.specificity();
                    if spec.is_none_or(|cur| cur < sp) {
                        spec = Some(sp);
                    }
                }
            }
            let Some(spec) = spec else { continue };
            for d in &r.decls {
                offer(
                    d,
                    Weight {
                        level: if d.important { 2 } else { 0 },
                        spec,
                        order: d.order,
                    },
                );
            }
        }
        if let Some(style) = n.attribute("style") {
            let context = format!("the style attribute on <{}>", n.local_name());
            let decls = self.parse_declarations(style.as_bytes(), &context)?;
            for d in &decls {
                offer(
                    d,
                    Weight {
                        level: if d.important { 3 } else { 1 },
                        spec: [0, 0, 0],
                        order: d.order,
                    },
                );
            }
        }
        Ok(best.into_iter().map(|(k, (_, v))| (k, v)).collect())
    }

    pub fn parse_stylesheet(&mut self, text: &str) -> Result<Vec<Rule>, MsError> {
        if self.strict && text.contains('\\') {
            return Err(MsError::Normalize {
                message: "a <style> element uses a CSS escape (\\), which can't be converted; write the characters themselves".to_string(),
            });
        }
        let css = self.strip_comments(text.as_bytes())?;
        let mut rules = Vec::new();
        let mut i = 0usize;
        loop {
            i = skip_ws(&css, i);
            if starts_bytes(&css, i, b"<!--") {
                i += 4;
            }
            if starts_bytes(&css, i, b"-->") {
                i += 3;
            }
            i = skip_ws(&css, i);
            if i >= css.len() {
                return Ok(rules);
            }
            if css[i] == b'@' {
                let end = css[i..]
                    .iter()
                    .position(|&c| is_css_ws(c) || matches!(c, b'{' | b';' | b'('))
                    .map(|p| i + p)
                    .unwrap_or(css.len());
                let name = bytes_str(&css[i..end]);
                self.reject(
                    format!(
                        "the <style> at-rule {} can't be converted; mockups can't use at-rules, so put the properties on the elements instead",
                        quote(&name)
                    ),
                    format!("CSS at-rule '{name}'"),
                )?;
                i = skip_at_rule(&css, i);
                continue;
            }
            let Some(open_rel) = css[i..].iter().position(|&c| c == b'{') else {
                let rest = collapse(&bytes_str(&css[i..]));
                self.reject(
                    format!(
                        "the <style> text {} isn't a rule (selectors {{ declarations }})",
                        quote(&rest)
                    ),
                    format!("CSS text '{rest}'"),
                )?;
                return Ok(rules);
            };
            let open = i + open_rel;
            let sel_text = collapse(&bytes_str(&css[i..open]));
            if let Some(bad_rel) = css[i..open].iter().position(|&c| c == b'}' || c == b';') {
                let bad = i + bad_rel;
                self.reject(
                    format!(
                        "the <style> text {} isn't a rule (selectors {{ declarations }})",
                        quote(&sel_text)
                    ),
                    format!("CSS text '{sel_text}'"),
                )?;
                i = bad + 1;
                continue;
            }
            let close = match find_block_end(&css, open + 1, &sel_text) {
                Ok(c) => c,
                Err(err) => {
                    let msg = match err {
                        MsError::Normalize { message } => message,
                        other => return Err(other),
                    };
                    self.reject(msg, format!("CSS rule '{sel_text}'"))?;
                    i = skip_block(&css, open);
                    continue;
                }
            };
            if !self.strict && css[i..=close].contains(&b'\\') {
                self.drop_label(format!("CSS rule '{sel_text}'"));
                i = close + 1;
                continue;
            }
            let selectors = self.parse_selector_list(&sel_text)?;
            if !selectors.is_empty() {
                let context = format!("the <style> rule {}", quote_css(&sel_text));
                let decls = self.parse_declarations(&css[open + 1..close], &context)?;
                rules.push(Rule { selectors, decls });
            }
            i = close + 1;
        }
    }

    fn strip_comments(&mut self, css: &[u8]) -> Result<Vec<u8>, MsError> {
        let mut out = Vec::with_capacity(css.len());
        let mut i = 0usize;
        while i < css.len() {
            if starts_bytes(css, i, b"/*") {
                match find_bytes(css, b"*/", i + 2) {
                    Some(end) => {
                        out.push(0x20);
                        i = end + 2;
                    }
                    None => {
                        self.reject(
                            "a <style> element has an unterminated /* comment",
                            "unterminated CSS comment".to_string(),
                        )?;
                        return Ok(out);
                    }
                }
            } else {
                out.push(css[i]);
                i += 1;
            }
        }
        Ok(out)
    }

    pub fn parse_selector_list(&mut self, list: &str) -> Result<Vec<Selector>, MsError> {
        let mut out = Vec::new();
        for part in split_outside(list.as_bytes(), b',') {
            let sel = collapse(&bytes_str(part));
            if sel.is_empty() {
                self.reject(
                    format!("the <style> rule {} has an empty selector", quote(list)),
                    format!("CSS rule '{list}'"),
                )?;
                continue;
            }
            match self.parse_selector(&sel) {
                Ok(s) => out.push(s),
                Err(err) => {
                    let msg = match err {
                        MsError::Normalize { message } => message,
                        other => return Err(other),
                    };
                    self.reject(msg, format!("CSS rule '{sel}'"))?;
                }
            }
        }
        Ok(out)
    }

    fn parse_selector(&self, sel: &str) -> Result<Selector, MsError> {
        let fix = "which can't be converted; put the properties on the elements instead";
        let s = sel.as_bytes();
        let mut i = 0usize;
        let ident = |i: &mut usize| -> String {
            let j = s[*i..]
                .iter()
                .position(|&c| !is_ident_byte(c))
                .map(|p| *i + p)
                .unwrap_or(s.len());
            let out = bytes_str(&s[*i..j]);
            *i = j;
            out
        };
        let compound_start = |i: &mut usize| -> Compound {
            let mut c = Compound::default();
            if *i < s.len() && s[*i] == b'*' {
                c.type_name = "*".to_string();
                *i += 1;
            } else if *i < s.len() && is_ident_byte(s[*i]) {
                c.type_name = ident(i);
            }
            c
        };
        let malformed = || MsError::Normalize {
            message: format!("the <style> rule {} has a malformed selector", quote(sel)),
        };
        let mut compounds = Vec::new();
        let mut combinators = Vec::new();
        let mut c = compound_start(&mut i);
        while i < s.len() {
            let ch = s[i];
            match ch {
                b'.' | b'#' => {
                    i += 1;
                    let name = ident(&mut i);
                    if name.is_empty() {
                        return Err(malformed());
                    }
                    if ch == b'.' {
                        c.classes.push(name);
                    } else {
                        c.ids.push(name);
                    }
                }
                b' ' | b'>' => {
                    let mut j = i;
                    while j < s.len() && s[j] == b' ' {
                        j += 1;
                    }
                    let combinator;
                    if ch == b' ' {
                        if j < s.len() && matches!(s[j], b'>' | b'+' | b'~') {
                            i = j;
                            continue;
                        }
                        if self.strict {
                            return Err(MsError::Normalize {
                                message: format!(
                                    "the <style> rule {} uses a descendant selector, {fix}",
                                    quote(sel)
                                ),
                            });
                        }
                        combinator = Combinator::Descendant;
                        i = j;
                    } else {
                        if self.strict {
                            return Err(MsError::Normalize {
                                message: format!(
                                    "the <style> rule {} uses a child combinator (>), {fix}",
                                    quote(sel)
                                ),
                            });
                        }
                        combinator = Combinator::Child;
                        i += 1;
                        while i < s.len() && s[i] == b' ' {
                            i += 1;
                        }
                    }
                    if c.is_empty() || i >= s.len() {
                        return Err(malformed());
                    }
                    compounds.push(c);
                    combinators.push(combinator);
                    c = compound_start(&mut i);
                }
                b'+' | b'~' => {
                    return Err(MsError::Normalize {
                        message: format!(
                            "the <style> rule {} uses a sibling combinator ({}), {fix}",
                            quote(sel),
                            ch as char
                        ),
                    });
                }
                b':' => {
                    let mut j = i + 1;
                    let mut kind = "pseudo-class";
                    if j < s.len() && s[j] == b':' {
                        j += 1;
                        kind = "pseudo-element";
                    }
                    while j < s.len() && is_ident_byte(s[j]) {
                        j += 1;
                    }
                    return Err(MsError::Normalize {
                        message: format!(
                            "the <style> rule {} uses the {kind} {}, {fix}",
                            quote(sel),
                            quote(&bytes_str(&s[i..j]))
                        ),
                    });
                }
                b'[' => {
                    return Err(MsError::Normalize {
                        message: format!(
                            "the <style> rule {} uses an attribute selector, {fix}",
                            quote(sel)
                        ),
                    });
                }
                b'&' => {
                    return Err(MsError::Normalize {
                        message: format!("the <style> rule {} uses nesting (&), {fix}", quote(sel)),
                    });
                }
                b'|' => {
                    return Err(MsError::Normalize {
                        message: format!(
                            "the <style> rule {} uses a namespace selector, {fix}",
                            quote(sel)
                        ),
                    });
                }
                _ => {
                    return Err(MsError::Normalize {
                        message: format!(
                            "the <style> rule {} has a selector that can't be converted; use a type, .class, #id or * selector",
                            quote(sel)
                        ),
                    });
                }
            }
        }
        if c.is_empty() {
            return Err(malformed());
        }
        compounds.push(c);
        Ok(Selector {
            compounds,
            combinators,
        })
    }

    fn parse_declarations(&mut self, block: &[u8], context: &str) -> Result<Vec<Decl>, MsError> {
        if self.strict && block.contains(&b'\\') {
            return Err(MsError::Normalize {
                message: format!(
                    "{context} uses a CSS escape (\\), which can't be converted; write the characters themselves"
                ),
            });
        }
        let mut out = Vec::new();
        for part in split_outside(block, b';') {
            let part_str = bytes_str(part);
            let raw = trim_ws(&part_str);
            if raw.is_empty() {
                continue;
            }
            if raw.contains('\\') {
                self.drop_label(format!("CSS declaration '{raw}'"));
                continue;
            }
            let Some(colon) = raw.find(':') else {
                self.reject(
                    format!("{context} has a declaration {} without a colon", quote(raw)),
                    format!("CSS declaration '{raw}'"),
                )?;
                continue;
            };
            let prop = trim_ws(&raw[..colon]).to_ascii_lowercase();
            let (value, important) = split_important(trim_ws(&raw[colon + 1..]));
            if ignored_prop(&prop) {
                continue;
            }
            if prop != "marker" && !is_presentation_prop(&prop) {
                self.reject(
                    format!(
                        "{context} sets the property {}, which isn't a mockup SVG presentation attribute and can't be converted; use properties like fill, stroke, opacity or font-size",
                        quote(&prop)
                    ),
                    format!("CSS property '{prop}'"),
                )?;
                continue;
            }
            if value.is_empty() {
                self.reject(
                    format!("{context} gives the property {} no value", quote(&prop)),
                    format!("CSS property '{prop}'"),
                )?;
                continue;
            }
            let lower = value.to_ascii_lowercase();
            if let Some(fn_prefix) = ["var(", "calc("].into_iter().find(|f| lower.contains(f)) {
                self.reject(
                    format!(
                        "{context} sets {} to {}, which uses {fn_prefix}) and can't be converted; write the value itself",
                        quote(&prop),
                        quote(&value)
                    ),
                    format!("CSS value '{prop}: {value}'"),
                )?;
                continue;
            }
            self.order += 1;
            if prop == "marker" {
                for p in ["marker-start", "marker-mid", "marker-end"] {
                    out.push(Decl {
                        prop: p.to_string(),
                        value: value.clone(),
                        important,
                        order: self.order,
                    });
                }
            } else {
                out.push(Decl {
                    prop,
                    value,
                    important,
                    order: self.order,
                });
            }
        }
        Ok(out)
    }
}

fn scan(n: &TreeNode, sheets: &mut Vec<String>, has_class_or_style: &mut bool) {
    if is_ignored_element(n.local_name()) {
        return;
    }
    if n.local_name() == "style" {
        let mut s = String::new();
        for c in &n.children {
            if matches!(c.kind, MsNodeKind::Text | MsNodeKind::Cdata) {
                s.push_str(&c.text);
            }
        }
        sheets.push(s);
        return;
    }
    if n.attributes
        .iter()
        .any(|a| a.name == "class" || a.name == "style")
    {
        *has_class_or_style = true;
    }
    for c in &n.children {
        if c.is_element() {
            scan(c, sheets, has_class_or_style);
        }
    }
}

fn set_attributes(n: &mut TreeNode, values: &HashMap<String, String>) {
    let mut out = Vec::new();
    let mut done = HashSet::new();
    for a in std::mem::take(&mut n.attributes) {
        if a.name == "class" || a.name == "style" {
            continue;
        }
        if let Some(v) = values.get(&a.name) {
            done.insert(a.name.clone());
            out.push(MsAttribute {
                name: a.name,
                value: v.clone(),
            });
        } else {
            out.push(a);
        }
    }
    for &p in PRESENTATION_PROPS {
        if !done.contains(p)
            && let Some(v) = values.get(p)
        {
            out.push(MsAttribute {
                name: p.to_string(),
                value: v.clone(),
            });
        }
    }
    n.attributes = out;
}

/// Removes a child element, and its whole line when nothing else shares it.
pub(crate) fn remove_child(i: usize, parent: &mut TreeNode) {
    let c = &mut parent.children;
    let can_merge = if i > 0
        && c[i - 1].kind == MsNodeKind::Text
        && i + 1 < c.len()
        && c[i + 1].kind == MsNodeKind::Text
    {
        let before = &c[i - 1].text;
        let after = &c[i + 1].text;
        if let (Some(nl), Some(end)) = (before.rfind('\n'), after.find('\n')) {
            if before[nl + 1..].chars().all(|ch| ch == ' ' || ch == '\t')
                && after[..end]
                    .chars()
                    .all(|ch| ch == ' ' || ch == '\t' || ch == '\r')
            {
                Some((nl, end))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    if let Some((nl, end)) = can_merge {
        c[i - 1].text.truncate(nl + 1);
        let rest = c[i + 1].text[end + 1..].to_string();
        if rest.is_empty() {
            c.remove(i + 1);
        } else {
            c[i + 1].text = rest;
        }
    }
    c.remove(i);
}

struct ElementInfo {
    local: String,
    id: String,
    classes: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct Decl {
    prop: String,
    value: String,
    important: bool,
    order: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Compound {
    type_name: String,
    ids: Vec<String>,
    classes: Vec<String>,
}

impl Compound {
    fn is_empty(&self) -> bool {
        self.type_name.is_empty() && self.ids.is_empty() && self.classes.is_empty()
    }

    fn matches(&self, e: &ElementInfo) -> bool {
        if !self.type_name.is_empty() && self.type_name != "*" && self.type_name != e.local {
            return false;
        }
        self.ids.iter().all(|id| id == &e.id) && self.classes.iter().all(|c| e.classes.contains(c))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
}

#[derive(Debug)]
pub(crate) struct Selector {
    compounds: Vec<Compound>,
    combinators: Vec<Combinator>,
}

impl Selector {
    fn specificity(&self) -> [usize; 3] {
        let mut s = [0, 0, 0];
        for c in &self.compounds {
            s[0] += c.ids.len();
            s[1] += c.classes.len();
            if !c.type_name.is_empty() && c.type_name != "*" {
                s[2] += 1;
            }
        }
        s
    }

    fn matches(&self, chain: &[ElementInfo]) -> bool {
        if self.compounds.is_empty() || chain.is_empty() {
            return false;
        }
        self.match_at(self.compounds.len() - 1, chain, chain.len() - 1)
    }

    fn match_at(&self, j: usize, chain: &[ElementInfo], k: usize) -> bool {
        if !self.compounds[j].matches(&chain[k]) {
            return false;
        }
        if j == 0 {
            return true;
        }
        match self.combinators[j - 1] {
            Combinator::Child => k > 0 && self.match_at(j - 1, chain, k - 1),
            Combinator::Descendant => (0..k).rev().any(|idx| self.match_at(j - 1, chain, idx)),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Rule {
    selectors: Vec<Selector>,
    decls: Vec<Decl>,
}

struct Weight {
    level: u8,
    spec: [usize; 3],
    order: usize,
}

impl Weight {
    fn less(&self, b: &Self) -> bool {
        if self.level != b.level {
            return self.level < b.level;
        }
        if self.spec != b.spec {
            return self.spec < b.spec;
        }
        self.order < b.order
    }
}

fn is_css_ws(c: u8) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0D | 0x0A | 0x0C)
}

fn is_ident_byte(c: u8) -> bool {
    c == b'-' || c == b'_' || c >= 0x80 || c.is_ascii_alphanumeric()
}

fn find_block_end(css: &[u8], start: usize, sel_text: &str) -> Result<usize, MsError> {
    let mut quote_ch = 0u8;
    let mut i = start;
    while i < css.len() {
        let c = css[i];
        if quote_ch != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote_ch {
                quote_ch = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote_ch = c;
        } else if c == b'{' {
            return Err(MsError::Normalize {
                message: format!(
                    "the <style> rule {} nests rules, which can't be converted; write each rule at the top level with a simple selector",
                    quote(sel_text)
                ),
            });
        } else if c == b'}' {
            return Ok(i);
        }
        i += 1;
    }
    Err(MsError::Normalize {
        message: format!(
            "the <style> rule {} is missing its closing }}",
            quote(sel_text)
        ),
    })
}

fn skip_block(css: &[u8], open: usize) -> usize {
    let mut depth = 0usize;
    let mut quote_ch = 0u8;
    let mut i = open;
    while i < css.len() {
        let c = css[i];
        if quote_ch != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote_ch {
                quote_ch = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote_ch = c;
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    css.len()
}

fn skip_at_rule(css: &[u8], start: usize) -> usize {
    let mut quote_ch = 0u8;
    let mut depth = 0usize;
    let mut i = start;
    while i < css.len() {
        let c = css[i];
        if quote_ch != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote_ch {
                quote_ch = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote_ch = c;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && c == b';' {
            return i + 1;
        } else if depth == 0 && c == b'{' {
            return skip_block(css, i);
        }
        i += 1;
    }
    css.len()
}

fn split_important(value: &str) -> (String, bool) {
    let u = value.as_bytes();
    let mut end = u.len();
    while end > 0 && is_css_ws(u[end - 1]) {
        end -= 1;
    }
    if end < 9 || !bytes_str(&u[end - 9..end]).eq_ignore_ascii_case("important") {
        return (value.to_string(), false);
    }
    let mut k = end - 9;
    while k > 0 && is_css_ws(u[k - 1]) {
        k -= 1;
    }
    if k == 0 || u[k - 1] != b'!' {
        return (value.to_string(), false);
    }
    (trim_ws(&bytes_str(&u[..k - 1])).to_string(), true)
}

fn ignored_prop(prop: &str) -> bool {
    matches!(prop, "cursor" | "pointer-events" | "user-select")
        || prop.starts_with("transition")
        || prop.starts_with("-webkit-")
        || prop.starts_with("-moz-")
}

fn split_outside(s: &[u8], sep: u8) -> Vec<&[u8]> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut quote_ch = 0u8;
    let mut i = 0usize;
    while i < s.len() {
        let c = s[i];
        if quote_ch != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote_ch {
                quote_ch = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote_ch = c;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth = depth.saturating_sub(1);
        } else if c == sep && depth == 0 {
            parts.push(&s[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    parts.push(&s[start.min(s.len())..]);
    parts
}

fn bytes_str(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn skip_ws(s: &[u8], mut i: usize) -> usize {
    while i < s.len() && is_css_ws(s[i]) {
        i += 1;
    }
    i
}

fn starts_bytes(s: &[u8], i: usize, literal: &[u8]) -> bool {
    i + literal.len() <= s.len() && &s[i..i + literal.len()] == literal
}

fn find_bytes(s: &[u8], literal: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + literal.len() <= s.len() {
        if &s[i..i + literal.len()] == literal {
            return Some(i);
        }
        i += 1;
    }
    None
}

pub(crate) fn trim_ws(s: &str) -> &str {
    s.trim()
}

fn fields(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

fn collapse(s: &str) -> String {
    fields(s).join(" ")
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn quote_css(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\\\""))
}

pub(crate) fn normalize_svg(source: &str) -> Result<String, MsError> {
    let Ok(mut tree) = Tree::parse(source) else {
        return Ok(source.to_string());
    };
    let mut css = CssCascade::new(true);
    if !css.apply(&mut tree)? {
        return Ok(source.to_string());
    }
    Ok(tree.serialized())
}

// MARK: UniFFI exports

#[uniffi::export]
pub fn ms_normalize_svg(source: String) -> Result<String, MsError> {
    normalize_svg(&source)
}

#[uniffi::export]
pub fn ms_validate_css_selector_list(list: String) -> Result<(), MsError> {
    let mut css = CssCascade::new(true);
    css.parse_selector_list(&list).map(|_| ())
}

#[uniffi::export]
pub fn ms_validate_css_stylesheet(text: String) -> Result<(), MsError> {
    let mut css = CssCascade::new(true);
    css.parse_stylesheet(&text).map(|_| ())
}
