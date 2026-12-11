//! The parser against the web's: every fixture in protocol/markdown must parse to the remark tree
//! web/scripts/markdown-fixtures.mjs wrote into protocol/markdown/expected (its `ast`).

use std::path::PathBuf;

use serde_json::{Value, json};

use super::*;

fn protocol_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../protocol/markdown")
}

/// The document in the normalized mdast shape the fixtures use (`MarkdownDocument.snapshot()`).
fn snapshot(doc: &MdDocument) -> Value {
    json!({
        "type": "root",
        "children": doc.blocks.iter().map(block_snapshot).collect::<Vec<_>>(),
        "footnotes": doc.footnotes.iter().map(|f| json!({
            "type": "footnote",
            "n": f.number,
            "children": f.blocks.iter().map(block_snapshot).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

fn inlines_snapshot(inlines: &[MdInline]) -> Vec<Value> {
    inlines.iter().map(inline_snapshot).collect()
}

fn block_snapshot(block: &MdBlock) -> Value {
    match block {
        MdBlock::Paragraph { inlines } => {
            json!({"type": "paragraph", "children": inlines_snapshot(inlines)})
        }
        MdBlock::Heading { level, inlines } => {
            json!({"type": "heading", "depth": level, "children": inlines_snapshot(inlines)})
        }
        MdBlock::Blockquote { blocks } => {
            json!({"type": "blockquote", "children": blocks.iter().map(block_snapshot).collect::<Vec<_>>()})
        }
        MdBlock::List { list } => {
            let mut node = json!({"type": "list", "ordered": list.ordered});
            if list.ordered {
                node["start"] = json!(list.start);
            }
            node["children"] = list
                .items
                .iter()
                .map(|item| {
                    let mut node = json!({
                        "type": "listItem",
                        "children": item.blocks.iter().map(block_snapshot).collect::<Vec<_>>(),
                    });
                    if let Some(checked) = item.checked {
                        node["checked"] = json!(checked);
                    }
                    node
                })
                .collect();
            node
        }
        MdBlock::Code { info, code } => json!({"type": "code", "info": info, "value": code}),
        MdBlock::Math { tex } => json!({"type": "math", "value": tex}),
        MdBlock::Html { html } => json!({"type": "html", "value": html}),
        MdBlock::ThematicBreak => json!({"type": "thematicBreak"}),
        MdBlock::Table { table } => {
            let row = |cells: &Vec<Vec<MdInline>>| {
                json!({"type": "tableRow", "children": cells.iter().map(|c| json!({
                    "type": "tableCell", "children": inlines_snapshot(c),
                })).collect::<Vec<_>>()})
            };
            let align: Vec<Value> = table
                .alignments
                .iter()
                .map(|a| match a {
                    Some(MdAlignment::Left) => json!("left"),
                    Some(MdAlignment::Center) => json!("center"),
                    Some(MdAlignment::Right) => json!("right"),
                    None => Value::Null,
                })
                .collect();
            let mut children = vec![row(&table.header)];
            children.extend(table.rows.iter().map(row));
            json!({"type": "table", "align": align, "children": children})
        }
    }
}

fn inline_snapshot(inline: &MdInline) -> Value {
    match inline {
        MdInline::Text { text } => json!({"type": "text", "value": text}),
        MdInline::Emphasis { children } => {
            json!({"type": "emphasis", "children": inlines_snapshot(children)})
        }
        MdInline::Strong { children } => {
            json!({"type": "strong", "children": inlines_snapshot(children)})
        }
        MdInline::Strikethrough { children } => {
            json!({"type": "delete", "children": inlines_snapshot(children)})
        }
        MdInline::Code { code } => json!({"type": "inlineCode", "value": code}),
        MdInline::Math { tex } => json!({"type": "inlineMath", "value": tex}),
        MdInline::Link {
            url,
            title,
            children,
        } => {
            let mut node =
                json!({"type": "link", "url": url, "children": inlines_snapshot(children)});
            if let Some(title) = title {
                node["title"] = json!(title);
            }
            node
        }
        MdInline::Image { url, alt, title } => {
            let mut node = json!({"type": "image", "url": url, "alt": alt});
            if let Some(title) = title {
                node["title"] = json!(title);
            }
            node
        }
        MdInline::LineBreak => json!({"type": "break"}),
        MdInline::Html { html } => json!({"type": "html", "value": html}),
        MdInline::FootnoteReference { number } => {
            json!({"type": "footnoteReference", "n": number})
        }
    }
}

fn read_json(path: PathBuf) -> Value {
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn fixtures_parse_to_the_web_structure() {
    let dir = protocol_dir();
    let fixtures = read_json(dir.join("fixtures.json"));
    let fixtures = fixtures.as_array().expect("fixtures.json is a list");
    assert!(fixtures.len() >= 6, "expected at least 6 fixtures");
    for fixture in fixtures {
        let name = fixture["name"].as_str().expect("fixture name");
        let chat = fixture["chat"].as_bool().unwrap_or(false);
        let cites: Vec<i64> = fixture["cites"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        let source = std::fs::read_to_string(dir.join(format!("fixtures/{name}.md")))
            .expect("fixture markdown");
        let want = read_json(dir.join(format!("expected/{name}.json")))["ast"].clone();
        let got = snapshot(&parse_markdown(source, chat, cites));
        assert_eq!(
            serde_json::to_string_pretty(&got).unwrap(),
            serde_json::to_string_pretty(&want).unwrap(),
            "fixture {name}"
        );
    }
}

fn parse(md: &str) -> MdDocument {
    parse_markdown(md.into(), false, vec![])
}

fn text(s: &str) -> MdInline {
    MdInline::Text { text: s.into() }
}

#[test]
fn math_inside_code_stays_code() {
    let doc = parse("`$$x$$` and $$y$$\n\n```\n$$\nz\n$$\n```");
    assert_eq!(
        doc.blocks[0],
        MdBlock::Paragraph {
            inlines: vec![
                MdInline::Code {
                    code: "$$x$$".into()
                },
                text(" and "),
                MdInline::Math { tex: "y".into() },
            ]
        }
    );
    assert_eq!(
        doc.blocks[1],
        MdBlock::Code {
            info: String::new(),
            code: "$$\nz\n$$".into()
        }
    );
}

#[test]
fn unclosed_display_math_runs_to_the_end() {
    let doc = parse("before\n\n$$\na + b\n```");
    assert_eq!(
        doc.blocks[1],
        MdBlock::Math {
            tex: "a + b\n```".into()
        }
    );
}

#[test]
fn chat_links_known_citations_and_ticket_keys_outside_code() {
    let doc = parse_markdown(
        "See [1] and [3], VESPER-12 but not `VESPER-13`.".into(),
        true,
        vec![1],
    );
    let MdBlock::Paragraph { inlines } = &doc.blocks[0] else {
        panic!("{doc:?}")
    };
    assert_eq!(
        inlines,
        &vec![
            text("See "),
            MdInline::Link {
                url: "cite:1".into(),
                title: None,
                children: vec![text("1")]
            },
            text(" and [3], "),
            MdInline::Link {
                url: "wikilink:VESPER-12".into(),
                title: None,
                children: vec![text("VESPER-12")]
            },
            text(" but not "),
            MdInline::Code {
                code: "VESPER-13".into()
            },
            text("."),
        ]
    );
}

#[test]
fn wiki_links_encode_their_ref_and_escape_their_label() {
    let doc = parse("[[Notes/a_b#Sec|]] [[x\\|y]] `[[not]]`");
    let MdBlock::Paragraph { inlines } = &doc.blocks[0] else {
        panic!("{doc:?}")
    };
    assert_eq!(
        inlines[0],
        MdInline::Link {
            url: "wikilink:Notes%2Fa_b%23Sec%7C".into(),
            title: None,
            children: vec![text("a_b › Sec")]
        }
    );
    assert_eq!(
        inlines[2],
        MdInline::Link {
            url: "wikilink:x%7Cy".into(),
            title: None,
            children: vec![text("y")]
        }
    );
    assert_eq!(
        inlines[4],
        MdInline::Code {
            code: "[[not]]".into()
        }
    );
}

#[test]
fn footnotes_are_numbered_by_first_reference_and_unreferenced_ones_dropped() {
    let doc = parse("b[^b] a[^a]\n\n[^a]: A\n[^b]: B\n[^c]: C");
    assert_eq!(doc.footnotes.len(), 2);
    assert_eq!(
        doc.footnotes[0].blocks,
        vec![MdBlock::Paragraph {
            inlines: vec![text("B")]
        }]
    );
    assert_eq!(doc.footnotes[1].number, 2);
}

#[test]
fn streaming_prefix_split_matches_full_markdown_parse() {
    let sample = "# Title\n\nFirst paragraph with **bold** and [1].\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n## Next\n\n- item 1\n- item 2\n\nFinal paragraph after list.\n\n$$\nx^2 + y^2 = z^2\n$$\n\nClosing line.";
    let mut stable_prefix = String::new();
    let mut stable_blocks: Vec<MdBlock> = Vec::new();
    let mut prefix = String::new();

    for line in sample.split_inclusive('\n') {
        prefix.push_str(line);
        let full = parse_markdown(prefix.clone(), true, vec![1]);
        let split = split_stable_streaming_prefix(&prefix);
        if split > 0 {
            let p_doc = parse_markdown(prefix[..split].to_string(), true, vec![1]);
            let t_doc = parse_markdown(prefix[split..].to_string(), true, vec![1]);
            let mut combined = p_doc.blocks;
            combined.extend(t_doc.blocks);
            assert_eq!(
                combined, full.blocks,
                "single split mismatch at: {prefix:?}"
            );
        }

        // Simulate incremental prefix extension like `ParsedMarkdown`.
        let tail = &prefix[stable_prefix.len()..];
        let tail_split = split_stable_streaming_prefix(tail);
        if tail_split > 0 {
            let newly_stable = &tail[..tail_split];
            stable_blocks.extend(parse_markdown(newly_stable.to_string(), true, vec![1]).blocks);
            stable_prefix.push_str(newly_stable);
        }
        let live_tail = &prefix[stable_prefix.len()..];
        let mut incremental = stable_blocks.clone();
        if !live_tail.is_empty() {
            incremental.extend(parse_markdown(live_tail.to_string(), true, vec![1]).blocks);
        }
        assert_eq!(
            incremental, full.blocks,
            "incremental parse mismatch at: {prefix:?}"
        );
    }
    assert!(
        !stable_prefix.is_empty(),
        "expected streaming prefix to advance over multi-block sample"
    );

    // Reference links and footnotes disable splitting (return 0) so definitions never break.
    assert_eq!(
        split_stable_streaming_prefix(
            "See [link][ref]\n\nParagraph 2\n\n[ref]: https://example.com"
        ),
        0
    );
    assert_eq!(
        split_stable_streaming_prefix("Text[^1]\n\nMore text\n\n[^1]: Note"),
        0
    );
}
