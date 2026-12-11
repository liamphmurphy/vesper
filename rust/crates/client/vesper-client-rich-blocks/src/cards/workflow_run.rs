//! `workflow-run`: workflow trigger card (`ChatWorkflowRunCard` in `ChatCardsLogic.swift`).

use super::fence::{is_uuid, trim_ws_nl};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbWorkflowRunCard {
    pub workflow_id: String,
    pub input: String,
}

#[uniffi::export]
pub fn parse_rb_workflow_run(source: String) -> Option<RbWorkflowRunCard> {
    let trimmed = trim_ws_nl(&source);
    let mut lines = trimmed.split('\n');
    let first = lines.next()?;
    let id = trim_ws_nl(first);
    if !is_uuid(id) {
        return None;
    }
    let rest: Vec<&str> = lines.collect();
    let input = trim_ws_nl(&rest.join("\n")).to_string();
    Some(RbWorkflowRunCard {
        workflow_id: id.to_ascii_lowercase(),
        input,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_uuid_and_multiline_input() {
        let card = parse_rb_workflow_run(
            "01A1BC65-D1CF-748A-8632-82B3F8BA9C9C\nGenerate a dungeon battle map\nwith grid\n"
                .into(),
        )
        .unwrap();
        assert_eq!(card.workflow_id, "01a1bc65-d1cf-748a-8632-82b3f8ba9c9c");
        assert_eq!(card.input, "Generate a dungeon battle map\nwith grid");
    }

    #[test]
    fn allows_empty_input_and_rejects_non_uuid() {
        let card = parse_rb_workflow_run("01a1bc65-d1cf-748a-8632-82b3f8ba9c9c".into()).unwrap();
        assert_eq!(card.input, "");
        assert!(parse_rb_workflow_run("not-a-uuid\ninput".into()).is_none());
        assert!(parse_rb_workflow_run("   ".into()).is_none());
    }
}
