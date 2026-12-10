use serde_json::{Value, json};

use super::session::{control_error, control_success};
use super::*;

fn golden_messages() -> Value {
    serde_json::from_str(include_str!("../../testdata/claude_messages.json")).unwrap()
}

#[test]
fn user_messages_and_control_responses_match_go() {
    let g = golden_messages();
    let images = [
        InlineImage {
            media_type: "image/png".into(),
            data: vec![0x89, b'P', b'N', b'G', 0, 1, 2],
        },
        InlineImage {
            media_type: "image/jpeg".into(),
            data: b"jpegdata".to_vec(),
        },
    ];
    let image_refs: Vec<&InlineImage> = images.iter().collect();
    assert_eq!(user_message("hello <b>", &[]), g["user_plain"]);
    assert_eq!(user_message("look", &image_refs), g["user_images"]);
    assert_eq!(
        control_success("r1", json!({"behavior": "allow", "updatedInput": {"a": 1}})),
        g["ok"]
    );
    assert_eq!(
        control_error("r2", "unsupported control request: foo"),
        g["err"]
    );
}

#[test]
fn block_text_flattens_like_go() {
    assert_eq!(block_text(None), "");
    assert_eq!(block_text(Some(&Value::Null)), "");
    assert_eq!(block_text(Some(&json!("hi"))), "hi");
    assert_eq!(
        block_text(Some(
            &json!([{"type": "text", "text": "a"}, null, {"type": "image"}, {"type": "text", "text": "b"}])
        )),
        "a\nb"
    );
    // Not text blocks: kept as JSON.
    assert_eq!(block_text(Some(&json!([1]))), "[1]");
    assert_eq!(block_text(Some(&json!(42))), "42");
}

#[test]
fn config_paths_take_the_tag() {
    assert_eq!(config_path("", "mcp.json"), ".vesper-run/mcp.json");
    assert_eq!(config_path("t1", "mcp.json"), ".vesper-run/t1-mcp.json");
}
