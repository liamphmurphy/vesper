use super::*;

fn hist(n: i64, body_len: usize) -> Vec<HandoffMessage> {
    // newest first, seq n..1
    (1..=n)
        .rev()
        .map(|i| HandoffMessage {
            seq: i,
            role: "user".into(),
            body: char::from(b'a' + (i % 26) as u8)
                .to_string()
                .repeat(body_len),
            ..HandoffMessage::default()
        })
        .collect()
}

fn msg(seq: i64, role: &str, body: &str) -> HandoffMessage {
    HandoffMessage {
        seq,
        role: role.into(),
        body: body.into(),
        ..HandoffMessage::default()
    }
}

fn render(h: &[HandoffMessage], total: usize, budget: usize, body: &str) -> String {
    render_handoff(h, total, budget, &HandoffContext::default(), body)
}

#[test]
fn keeps_newest_at_budget_boundary() {
    let h = hist(5, 100);
    let entry = runes(&handoff_entry(&h[0], &h[0].body));
    // Room for exactly three entries after the header (worst-case omitted=5).
    let budget = runes(&handoff_header_with(5, "", "")) + 3 * entry;
    let got = render(&h, 5, budget, "NEW");
    assert!(got.contains("2 earlier message(s) were omitted"), "{got}");
    for kept in ["[3] ", "[4] ", "[5] "] {
        assert!(got.contains(kept), "missing newest {kept}");
    }
    for dropped in ["[1] ", "[2] "] {
        assert!(!got.contains(dropped), "kept oldest {dropped}");
    }
    assert!(
        got.find("[3] ") < got.find("[5] "),
        "oldest-first order broken"
    );
    assert!(
        got.ends_with(&format!("{HANDOFF_FOOTER}NEW")),
        "new prompt must follow history separately"
    );
    // One char less drops another message.
    let got = render(&h, 5, budget - 1, "NEW");
    assert!(got.contains("3 earlier message(s) were omitted") && !got.contains("[3] "));
    // Everything fits: no omission note.
    let got = render(&h, 5, 0, "NEW");
    assert!(!got.contains("omitted") && got.contains("[1] "), "{got}");
}

#[test]
fn counts_rows_beyond_query() {
    let got = render(&hist(3, 10), 50, 0, "NEW");
    assert!(got.contains("47 earlier message(s) were omitted"), "{got}");
}

#[test]
fn clips_oversized_newest_message() {
    let h = vec![
        HandoffMessage {
            seq: 2,
            role: "assistant".into(),
            harness: "codex".into(),
            model: "m".into(),
            body: "x".repeat(5000),
            ..HandoffMessage::default()
        },
        msg(1, "user", "old"),
    ];
    let got = render(&h, 2, 500, "NEW");
    let hist = got.strip_suffix(&format!("{HANDOFF_FOOTER}NEW")).unwrap();
    assert!(
        runes(hist) <= 500
            && got.contains("clipped")
            && got.contains("1 earlier")
            && !got.contains("[1] "),
        "len={} {got}",
        runes(hist)
    );
}

/// An svg-image reply of about `n` characters that ends in `</svg>`, so a
/// clipped copy is easy to tell from a whole one.
fn mockup(label: &str, n: usize) -> String {
    let pad = r#"<rect x="1" y="1" width="2" height="2"/>"#.repeat(n / 40);
    format!(
        "Here's the {label} mockup.\n\n```svg-image\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><title>{label}</title>{pad}</svg>\n```\n\nWant changes?"
    )
}

fn maya(seq: i64, body: String) -> HandoffMessage {
    HandoffMessage {
        persona: "Maya".into(),
        ..msg(seq, "assistant", &body)
    }
}

#[test]
fn keeps_newest_mockup_whole() {
    let h = vec![
        msg(4, "user", "Make the sidebar narrower."),
        maya(3, mockup("v2", 30000)),
        msg(2, "user", "Redo it with a sidebar."),
        maya(1, mockup("v1", 30000)),
    ];
    let got = render(&h, 4, DEFAULT_HANDOFF_CHARS, "Now redraw it.");
    assert!(
        got.contains("<title>v2</title>") && got.contains("</svg>\n```"),
        "newest mockup is not in the handoff whole"
    );
    assert!(
        !got.contains("<title>v1</title>"),
        "an earlier version was handed over too"
    );
    assert!(got.contains("[earlier svg-image block omitted"));
    for kept in [
        "[1] assistant Maya",
        "Redo it with a sidebar.",
        "[3] assistant Maya",
        "Want changes?",
    ] {
        assert!(got.contains(kept), "missing {kept:?}");
    }
    assert!(!got.contains("omitted to fit"));
    assert!(
        got.find("Latest artifacts") < got.find(HANDOFF_FOOTER) && got.ends_with("Now redraw it."),
        "artifacts must come after the history and before the new message"
    );
}

#[test]
fn pins_newest_of_each_kind() {
    let h = vec![
        msg(
            3,
            "assistant",
            "```app\n<p>calc v2</p>\n```\n```svg-steps\n<svg>steps</svg>\n1. one\n```",
        ),
        msg(2, "assistant", "```app\n<p>calc v1</p>\n```"),
        msg(1, "assistant", &mockup("only", 100)),
    ];
    let got = render(&h, 3, 0, "NEW");
    for want in [
        "From message [1] (svg-image)",
        "<title>only</title>",
        "From message [3] (app)",
        "calc v2",
        "From message [3] (svg-steps)",
        "1. one",
    ] {
        assert!(got.contains(want), "missing {want:?}");
    }
    assert!(!got.contains("calc v1"), "earlier app version handed over");
}

#[test]
fn leaves_other_blocks_and_plain_history_alone() {
    let body = "Run this:\n```go\nfmt.Println(1)\n```\n```chart\n{}\n```";
    let got = render(&[msg(1, "assistant", body)], 1, 0, "NEW");
    assert!(
        got.contains(body),
        "ordinary code blocks must stay in place"
    );
    assert!(!got.contains("Latest artifacts"));
}

#[test]
fn shows_canvases() {
    let hc = HandoffContext {
        canvases: vec![
            HandoffCanvas {
                id: "c-old".into(),
                kind: "text".into(),
                title: "Plan".into(),
                version: 2,
                body: String::new(),
            },
            HandoffCanvas {
                id: "c-new".into(),
                kind: "svg".into(),
                title: "Settings mockup".into(),
                version: 5,
                body: "<svg>```tricky```</svg>".into(),
            },
        ],
        ..HandoffContext::default()
    };
    let h = vec![msg(1, "assistant", "```canvas\nc-new\n```")];
    let got = render_handoff(&h, 1, 0, &hc, "NEW");
    for want in [
        "canvas_read",
        r#"c-old "Plan" (text, version 2)"#,
        r#"c-new "Settings mockup" (svg, version 5)"#,
        "````svg\n<svg>```tricky```</svg>\n````",
    ] {
        assert!(got.contains(want), "missing {want:?} in\n{got}");
    }
    assert_eq!(got.matches("Most recently changed canvas").count(), 1);
}

#[test]
fn shows_image_prompts() {
    let hc = HandoffContext {
        image_prompts: vec!["a teal fox, flat vector".into(), "a red fox".into()],
        ..HandoffContext::default()
    };
    let got = render_handoff(&[msg(1, "user", "draw a fox")], 1, 0, &hc, "make it bigger");
    assert!(
        got.contains("1. a teal fox, flat vector\n2. a red fox"),
        "{got}"
    );
}

#[test]
fn fenced_blocks_cases() {
    let cases: [(&str, &str, &[&str]); 6] = [
        (
            "backticks and tildes",
            "a\n```svg-image\nx\n```\n~~~app\ny\n~~~\n",
            &["svg-image", "app"],
        ),
        (
            "longer fence holds a shorter one",
            "````svg-image\n```\nstill inside\n````\n",
            &["svg-image"],
        ),
        (
            "closing fence must be the same character",
            "```app\n~~~\n```",
            &["app"],
        ),
        (
            "unclosed runs to the end",
            "text\n```svg-image\n<svg>",
            &["svg-image"],
        ),
        (
            "indented in a list, kind case-folded",
            "- item\n  ```SVG-Image title\n  <svg/>\n  ```",
            &["svg-image"],
        ),
        ("two backticks is not a fence", "``app``\n", &[]),
    ];
    for (name, body, kinds) in cases {
        let got: Vec<String> = fenced_blocks(body).into_iter().map(|b| b.kind).collect();
        assert_eq!(got, kinds, "{name}");
    }
    let body = "pre\n```app\nx\n```\npost";
    let b = &fenced_blocks(body)[0];
    assert_eq!(&body[b.start..b.end], "```app\nx\n```\n");
}

#[test]
fn options_customize_header_pins_git_and_footer() {
    let opts = HandoffOptions {
        lead: COMPACT_LEAD.into(),
        focus: " the auth bug ".into(),
        git_brief: "On branch main\n".into(),
        pinned_messages: vec![msg(7, "user", "keep me")],
        footer: RELAY_FOOTER.into(),
    };
    let got = render_handoff_with(
        &[msg(1, "user", "hi")],
        1,
        0,
        &HandoffContext::default(),
        &opts,
        "note",
    );
    assert!(got.starts_with(COMPACT_LEAD));
    assert!(got.contains("\nCompaction focus requested by the user: the auth bug\n\n"));
    assert!(got.contains(
        "## Pinned messages (preserved verbatim across compaction)\n[7] user:\nkeep me\n\n"
    ));
    assert!(got.contains("## Workspace git state\nOn branch main\n\n"));
    assert!(got.ends_with("---\nnote"));
}
