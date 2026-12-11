//! Order-preserving XML tree for mockup SVGs, shared by the profile validator, the normalizer,
//! the simplifier, the document inspector and the editor operations.

use std::collections::HashSet;

use super::MsError;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MsAttribute {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MsNodeKind {
    Element,
    Text,
    Comment,
    Cdata,
}

/// One node in a flat-arena `MsTree`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MsNode {
    pub kind: MsNodeKind,
    pub name: String,
    pub attributes: Vec<MsAttribute>,
    pub children: Vec<u32>,
    pub text: String,
}

/// Flat-arena representation of a parsed SVG XML document for UniFFI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MsTree {
    pub nodes: Vec<MsNode>,
    pub root: u32,
    pub leading: Vec<u32>,
    pub trailing: Vec<u32>,
    pub declaration: Option<String>,
}

/// Internal recursive XML node used by all Rust MockupSVG algorithms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeNode {
    pub kind: MsNodeKind,
    pub name: String,
    pub attributes: Vec<MsAttribute>,
    pub children: Vec<TreeNode>,
    pub text: String,
}

impl TreeNode {
    pub fn element(name: impl Into<String>) -> Self {
        Self {
            kind: MsNodeKind::Element,
            name: name.into(),
            attributes: Vec::new(),
            children: Vec::new(),
            text: String::new(),
        }
    }

    pub fn element_with(
        name: impl Into<String>,
        attributes: Vec<MsAttribute>,
        children: Vec<TreeNode>,
    ) -> Self {
        Self {
            kind: MsNodeKind::Element,
            name: name.into(),
            attributes,
            children,
            text: String::new(),
        }
    }

    pub fn text(value: impl Into<String>) -> Self {
        Self {
            kind: MsNodeKind::Text,
            name: String::new(),
            attributes: Vec::new(),
            children: Vec::new(),
            text: value.into(),
        }
    }

    pub fn comment(value: impl Into<String>) -> Self {
        Self {
            kind: MsNodeKind::Comment,
            name: String::new(),
            attributes: Vec::new(),
            children: Vec::new(),
            text: value.into(),
        }
    }

    pub fn cdata(value: impl Into<String>) -> Self {
        Self {
            kind: MsNodeKind::Cdata,
            name: String::new(),
            attributes: Vec::new(),
            children: Vec::new(),
            text: value.into(),
        }
    }

    pub fn is_element(&self) -> bool {
        self.kind == MsNodeKind::Element
    }

    pub fn local_name(&self) -> &str {
        match self.name.rfind(':') {
            Some(pos) => &self.name[pos + 1..],
            None => &self.name,
        }
    }

    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_str())
    }

    pub fn set_attribute(&mut self, name: &str, value: Option<String>) {
        if let Some(pos) = self.attributes.iter().position(|a| a.name == name) {
            if let Some(v) = value {
                self.attributes[pos].value = v;
            } else {
                self.attributes.remove(pos);
            }
        } else if let Some(v) = value {
            self.attributes.push(MsAttribute {
                name: name.to_string(),
                value: v,
            });
        }
    }

    pub fn text_content(&self) -> String {
        match self.kind {
            MsNodeKind::Text | MsNodeKind::Cdata => self.text.clone(),
            MsNodeKind::Comment => String::new(),
            MsNodeKind::Element => {
                let mut out = String::new();
                for c in &self.children {
                    out.push_str(&c.text_content());
                }
                out
            }
        }
    }
}

/// Internal recursive XML tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tree {
    pub leading: Vec<TreeNode>,
    pub root: TreeNode,
    pub trailing: Vec<TreeNode>,
    pub declaration: Option<String>,
}

impl Tree {
    pub fn parse(source: &str) -> Result<Self, MsError> {
        let chars: Vec<char> = source.chars().collect();
        let mut parser = Parser::new(&chars);
        parser.document()
    }

    pub fn serialized(&self) -> String {
        let mut out = String::new();
        if let Some(decl) = &self.declaration {
            out.push_str("<?xml ");
            out.push_str(decl);
            out.push_str("?>\n");
        }
        for n in &self.leading {
            write_node(n, &mut out);
        }
        write_node(&self.root, &mut out);
        for n in &self.trailing {
            write_node(n, &mut out);
        }
        out
    }

    pub fn child_path(parent: &str, index: usize) -> String {
        if parent.is_empty() {
            index.to_string()
        } else {
            format!("{parent}.{index}")
        }
    }

    pub fn indices(path: &str) -> Option<Vec<usize>> {
        if path.is_empty() {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        for seg in path.split('.') {
            let i: usize = seg.parse().ok()?;
            out.push(i);
        }
        Some(out)
    }

    pub fn parent_path(path: &str) -> Option<String> {
        if path.is_empty() {
            return None;
        }
        match path.rfind('.') {
            Some(dot) => Some(path[..dot].to_string()),
            None => Some(String::new()),
        }
    }

    pub fn node(&self, path: &str) -> Option<&TreeNode> {
        let idx = Self::indices(path)?;
        let mut n = &self.root;
        for i in idx {
            n = n.children.get(i)?;
        }
        Some(n)
    }

    pub fn node_mut(&mut self, path: &str) -> Option<&mut TreeNode> {
        let idx = Self::indices(path)?;
        let mut n = &mut self.root;
        for i in idx {
            n = n.children.get_mut(i)?;
        }
        Some(n)
    }

    pub fn to_ms_tree(&self) -> MsTree {
        let mut nodes = Vec::new();
        fn push_node(n: &TreeNode, arena: &mut Vec<MsNode>) -> u32 {
            let idx = arena.len() as u32;
            arena.push(MsNode {
                kind: n.kind,
                name: n.name.clone(),
                attributes: n.attributes.clone(),
                children: Vec::with_capacity(n.children.len()),
                text: n.text.clone(),
            });
            let mut child_ids = Vec::with_capacity(n.children.len());
            for c in &n.children {
                child_ids.push(push_node(c, arena));
            }
            arena[idx as usize].children = child_ids;
            idx
        }
        let leading = self
            .leading
            .iter()
            .map(|n| push_node(n, &mut nodes))
            .collect();
        let root = push_node(&self.root, &mut nodes);
        let trailing = self
            .trailing
            .iter()
            .map(|n| push_node(n, &mut nodes))
            .collect();
        MsTree {
            nodes,
            root,
            leading,
            trailing,
            declaration: self.declaration.clone(),
        }
    }

    pub fn from_ms_tree(ms: &MsTree) -> Option<Self> {
        fn build(id: u32, arena: &[MsNode], depth: usize) -> Option<TreeNode> {
            if depth > 256 {
                return None;
            }
            let n = arena.get(id as usize)?;
            let mut children = Vec::with_capacity(n.children.len());
            for &cid in &n.children {
                children.push(build(cid, arena, depth + 1)?);
            }
            Some(TreeNode {
                kind: n.kind,
                name: n.name.clone(),
                attributes: n.attributes.clone(),
                children,
                text: n.text.clone(),
            })
        }
        let root = build(ms.root, &ms.nodes, 0)?;
        let mut leading = Vec::with_capacity(ms.leading.len());
        for &id in &ms.leading {
            leading.push(build(id, &ms.nodes, 0)?);
        }
        let mut trailing = Vec::with_capacity(ms.trailing.len());
        for &id in &ms.trailing {
            trailing.push(build(id, &ms.nodes, 0)?);
        }
        Some(Tree {
            leading,
            root,
            trailing,
            declaration: ms.declaration.clone(),
        })
    }
}

fn write_node(n: &TreeNode, out: &mut String) {
    match n.kind {
        MsNodeKind::Text => escape_text(&n.text, out),
        MsNodeKind::Comment => {
            out.push_str("<!--");
            out.push_str(&n.text);
            out.push_str("-->");
        }
        MsNodeKind::Cdata => {
            out.push_str("<![CDATA[");
            out.push_str(&n.text);
            out.push_str("]]>");
        }
        MsNodeKind::Element => {
            out.push('<');
            out.push_str(&n.name);
            for a in &n.attributes {
                out.push(' ');
                out.push_str(&a.name);
                out.push_str("=\"");
                escape_attribute(&a.value, out);
                out.push('"');
            }
            if n.children.is_empty() {
                out.push_str("/>");
            } else {
                out.push('>');
                for c in &n.children {
                    write_node(c, out);
                }
                out.push_str("</");
                out.push_str(&n.name);
                out.push('>');
            }
        }
    }
}

fn escape_text(s: &str, out: &mut String) {
    out.reserve(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn escape_attribute(s: &str, out: &mut String) {
    out.reserve(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#9;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(ch),
        }
    }
}

struct Parser<'a> {
    s: &'a [char],
    i: usize,
    line: u32,
}

impl<'a> Parser<'a> {
    fn new(s: &'a [char]) -> Self {
        Self { s, i: 0, line: 1 }
    }

    fn at_end(&self) -> bool {
        self.i >= self.s.len()
    }

    fn fail(&self, message: impl Into<String>) -> MsError {
        MsError::Parse {
            message: message.into(),
            line: self.line,
        }
    }

    fn peek(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }

    fn starts_with(&self, literal: &str) -> bool {
        let mut k = self.i;
        for ch in literal.chars() {
            match self.s.get(k) {
                Some(&c) if c == ch => k += 1,
                _ => return false,
            }
        }
        true
    }

    fn advance(&mut self, n: usize) {
        for _ in 0..n {
            if self.i < self.s.len() {
                if self.s[self.i] == '\n' {
                    self.line += 1;
                }
                self.i += 1;
            }
        }
    }

    fn expect(&mut self, literal: &str) -> Result<(), MsError> {
        if !self.starts_with(literal) {
            return Err(self.fail(format!("expected \"{literal}\"")));
        }
        self.advance(literal.chars().count());
        Ok(())
    }

    fn skip_space(&mut self) {
        while let Some(c) = self.peek(0) {
            if Self::is_space(c) {
                self.advance(1);
            } else {
                break;
            }
        }
    }

    fn is_space(c: char) -> bool {
        matches!(c, ' ' | '\n' | '\t' | '\r')
    }

    fn is_name_start(c: char) -> bool {
        c == ':' || c == '_' || c.is_ascii_alphabetic() || (c as u32) >= 0xC0
    }

    fn is_name_char(c: char) -> bool {
        Self::is_name_start(c) || c == '-' || c == '.' || c.is_ascii_digit() || (c as u32) == 0xB7
    }

    fn name(&mut self) -> Result<String, MsError> {
        match self.peek(0) {
            Some(c) if Self::is_name_start(c) => {}
            _ => return Err(self.fail("expected a name")),
        }
        let mut out = String::new();
        while let Some(c) = self.peek(0) {
            if Self::is_name_char(c) {
                out.push(c);
                self.advance(1);
            } else {
                break;
            }
        }
        Ok(out)
    }

    fn slice_string(&self, start: usize, end: usize) -> String {
        self.s[start..end].iter().collect()
    }

    fn document(&mut self) -> Result<Tree, MsError> {
        if self.s.first() == Some(&'\u{FEFF}') {
            self.i = 1;
        }
        let mut declaration: Option<String> = None;
        if self.starts_with("<?xml")
            && self
                .peek(5)
                .is_some_and(|next| Self::is_space(next) || next == '?')
        {
            self.advance(5);
            let start = self.i;
            while !self.at_end() && !self.starts_with("?>") {
                self.advance(1);
            }
            if self.at_end() {
                return Err(self.fail("unterminated XML declaration"));
            }
            let raw = self.slice_string(start, self.i);
            let trimmed = raw
                .trim_matches(|c: char| {
                    c == ' ' || c == '\t' || (c.is_whitespace() && c != '\n' && c != '\r')
                })
                .to_string();
            declaration = Some(trimmed);
            self.advance(2);
        }
        let mut leading: Vec<TreeNode> = Vec::new();
        let mut root: Option<TreeNode> = None;
        let mut trailing: Vec<TreeNode> = Vec::new();
        loop {
            let ws_start = self.i;
            self.skip_space();
            let ws = self.slice_string(ws_start, self.i);
            if !ws.is_empty() && root.is_none() && (!leading.is_empty() || declaration.is_some()) {
                leading.push(TreeNode::text(ws.clone()));
            }
            if !ws.is_empty() && root.is_some() {
                trailing.push(TreeNode::text(ws));
            }
            if self.at_end() {
                break;
            }
            if self.starts_with("<!--") {
                let c = self.comment()?;
                if root.is_none() {
                    leading.push(c);
                } else {
                    trailing.push(c);
                }
            } else if self.starts_with("<?") {
                return Err(self.fail("processing instructions aren't allowed"));
            } else if self.starts_with("<!") {
                return Err(self.fail("a DOCTYPE or declaration isn't allowed"));
            } else if self.starts_with("<") {
                if root.is_some() {
                    return Err(self.fail("only one root element is allowed"));
                }
                root = Some(self.element()?);
            } else {
                return Err(self.fail("text outside the root element"));
            }
        }
        if declaration.is_some() && leading.first().is_some_and(|n| n.kind == MsNodeKind::Text) {
            leading.remove(0);
        }
        let root = root.ok_or_else(|| self.fail("no root element"))?;
        if trailing.last().is_some_and(|n| {
            n.kind == MsNodeKind::Text && n.text.chars().all(|c| c.is_whitespace())
        }) {
            trailing.pop();
            trailing.push(TreeNode::text("\n"));
        }
        Ok(Tree {
            leading,
            root,
            trailing,
            declaration,
        })
    }

    fn comment(&mut self) -> Result<TreeNode, MsError> {
        self.expect("<!--")?;
        let start = self.i;
        while !self.at_end() && !self.starts_with("-->") {
            self.advance(1);
        }
        if self.at_end() {
            return Err(self.fail("unterminated comment"));
        }
        let body = self.slice_string(start, self.i);
        self.advance(3);
        Ok(TreeNode::comment(body))
    }

    fn element(&mut self) -> Result<TreeNode, MsError> {
        self.expect("<")?;
        let tag = self.name()?;
        let mut node = TreeNode::element(tag.clone());
        let mut seen = HashSet::new();
        loop {
            let had_space = self.peek(0).is_some_and(Self::is_space);
            self.skip_space();
            if self.starts_with("/>") {
                self.advance(2);
                return Ok(node);
            }
            if self.starts_with(">") {
                self.advance(1);
                break;
            }
            if !had_space {
                return Err(self.fail(format!(
                    "expected whitespace before an attribute in <{tag}>"
                )));
            }
            let attr = self.name()?;
            if !seen.insert(attr.clone()) {
                return Err(self.fail(format!("duplicate attribute {attr} on <{tag}>")));
            }
            self.skip_space();
            self.expect("=")?;
            self.skip_space();
            let q = match self.peek(0) {
                Some(c) if c == '"' || c == '\'' => c,
                _ => return Err(self.fail("attribute values must be quoted")),
            };
            self.advance(1);
            let mut value = String::new();
            while let Some(c) = self.peek(0) {
                if c == q {
                    break;
                }
                if c == '<' {
                    return Err(self.fail("\"<\" isn't allowed in an attribute value"));
                }
                if c == '&' {
                    value.push_str(&self.entity()?);
                } else {
                    value.push(if matches!(c, '\n' | '\t' | '\r') {
                        ' '
                    } else {
                        c
                    });
                    self.advance(1);
                }
            }
            if self.at_end() {
                return Err(self.fail("unterminated attribute value"));
            }
            self.advance(1);
            node.attributes.push(MsAttribute { name: attr, value });
        }
        // Content
        let mut text = String::new();
        let flush = |text: &mut String, node: &mut TreeNode| {
            if !text.is_empty() {
                node.children.push(TreeNode::text(std::mem::take(text)));
            }
        };
        loop {
            if self.at_end() {
                return Err(self.fail(format!("<{tag}> isn't closed")));
            }
            if self.starts_with("</") {
                flush(&mut text, &mut node);
                self.advance(2);
                let close = self.name()?;
                if close != tag {
                    return Err(self.fail(format!("</{close}> doesn't close <{tag}>")));
                }
                self.skip_space();
                self.expect(">")?;
                return Ok(node);
            } else if self.starts_with("<!--") {
                flush(&mut text, &mut node);
                node.children.push(self.comment()?);
            } else if self.starts_with("<![CDATA[") {
                flush(&mut text, &mut node);
                self.advance(9);
                let start = self.i;
                while !self.at_end() && !self.starts_with("]]>") {
                    self.advance(1);
                }
                if self.at_end() {
                    return Err(self.fail("unterminated CDATA section"));
                }
                node.children
                    .push(TreeNode::cdata(self.slice_string(start, self.i)));
                self.advance(3);
            } else if self.starts_with("<?") {
                return Err(self.fail("processing instructions aren't allowed"));
            } else if self.starts_with("<!") {
                return Err(self.fail("declarations aren't allowed inside elements"));
            } else if self.starts_with("<") {
                flush(&mut text, &mut node);
                node.children.push(self.element()?);
            } else if self.peek(0) == Some('&') {
                text.push_str(&self.entity()?);
            } else if self.peek(0) == Some('\r') {
                self.advance(1);
                if self.peek(0) != Some('\n') {
                    text.push('\n');
                }
            } else if let Some(c) = self.peek(0) {
                text.push(c);
                self.advance(1);
            }
        }
    }

    fn entity(&mut self) -> Result<String, MsError> {
        self.expect("&")?;
        let start = self.i;
        while let Some(c) = self.peek(0) {
            if c == ';' {
                break;
            }
            if self.i - start >= 12 {
                return Err(self.fail("malformed entity reference"));
            }
            self.advance(1);
        }
        if self.at_end() {
            return Err(self.fail("unterminated entity reference"));
        }
        let body = self.slice_string(start, self.i);
        self.advance(1);
        match body.as_str() {
            "lt" => Ok("<".to_string()),
            "gt" => Ok(">".to_string()),
            "amp" => Ok("&".to_string()),
            "quot" => Ok("\"".to_string()),
            "apos" => Ok("'".to_string()),
            _ => {
                let code = if let Some(hex) =
                    body.strip_prefix("#x").or_else(|| body.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16).ok()
                } else if let Some(dec) = body.strip_prefix('#') {
                    dec.parse::<u32>().ok()
                } else {
                    None
                };
                match code.and_then(|c| if c == 0 { None } else { char::from_u32(c) }) {
                    Some(ch) => Ok(ch.to_string()),
                    None => Err(self.fail(format!("undefined entity &{body};"))),
                }
            }
        }
    }
}

#[uniffi::export]
pub fn ms_parse_tree(source: String) -> Result<MsTree, MsError> {
    let tree = Tree::parse(&source)?;
    Ok(tree.to_ms_tree())
}

#[uniffi::export]
pub fn ms_serialize_tree(tree: MsTree) -> String {
    Tree::from_ms_tree(&tree)
        .map(|t| t.serialized())
        .unwrap_or_default()
}
