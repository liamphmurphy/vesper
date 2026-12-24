use super::*;

pub(in crate::shell::hub) fn card_source(c: &Value) -> Option<String> {
    let id = field(c, "source_id");
    match field(c, "source_kind") {
        "web" | "video" if valid(id) => Some(format!("/library/{id}")),
        "pdf" if crate::live::media::document_resource(id).is_some() => Some(format!(
            "/pdf?src={}{}",
            url::form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>(),
            field(c, "hint")
                .strip_prefix("Page ")
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| format!("&page={n}"))
                .unwrap_or_default()
        )),
        _ => None,
    }
}
pub(super) fn study_passage(
    chunks: &[(String, String, Value)],
    target: &Value,
    mark: Option<&Value>,
) -> Option<usize> {
    let quote = mark
        .map_or_else(|| field(target, "back"), |m| field(m, "quote"))
        .trim();
    let hint = field(target, "hint");
    let position = hint
        .strip_prefix("Paragraph ")
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1));
    let time = mark.and_then(|m| m["locator"]["start_sec"].as_f64());
    let exact = chunks
        .iter()
        .position(|(_, _, v)| time.is_some() && v["start_sec"].as_f64() == time);
    let by_hint = chunks.iter().position(|(_, _, v)| {
        v["start_sec"]
            .as_f64()
            .is_some_and(|t| timestamp(t) == hint)
    });
    let matching = |i: usize| {
        chunks
            .get(i)
            .is_some_and(|(_, text, _)| !quote.is_empty() && text.contains(quote))
    };
    exact
        .or_else(|| position.or(by_hint).filter(|i| matching(*i)))
        .or_else(|| (0..chunks.len()).find(|i| matching(*i)))
        .or_else(|| position.filter(|i| *i < chunks.len()))
        .or(by_hint)
}

fn timestamp(seconds: f64) -> String {
    format!("At {}:{:02}", seconds as u64 / 60, seconds as u64 % 60)
}
fn card_input(v: &Value, question: &str, answer: &str) -> Value {
    let mut card = json!({"source_kind":v["source_kind"],"source_id":v["source_id"],"source_title":v["source_title"],"front":question,"back":answer,"deck":"Reading"});
    if valid(field(v, "id")) {
        card["annotation_id"] = v["id"].clone()
    }
    if let Some(t) = v["locator"]["start_sec"].as_f64() {
        card["hint"] = json!(timestamp(t))
    }
    if let Some(i) = v["locator"]["paragraph"].as_u64() {
        card["hint"] = json!(format!("Paragraph {}", i.saturating_add(1)))
    }
    if let Some(i) = v["locator"]["page_index"].as_u64() {
        card["hint"] = json!(format!("Page {}", i.saturating_add(1)))
    }
    card
}
impl Workspace {
    pub(in crate::shell) fn study_card(&mut self, source: Value, w: &mut Window, cx: &mut Cx) {
        let sh = Sheet::new("New flashcard", field(&source, "source_title"))
            .line("Question", field(&source, "note"), w, cx)
            .area("Answer", field(&source, "quote"), w, cx);
        self.show_sheet(
            sh.action("Add to Active Retention", move |s, f, w, cx| {
                if f.iter().any(|x| x.trim().is_empty()) {
                    return Err("Enter both a question and an answer.".into());
                }
                let body = card_input(&source, &f[0], &f[1]);
                s.sheet_request(
                    Method::POST,
                    "/api/v1/retention/cards".into(),
                    Some(body),
                    w,
                    cx,
                    |s, _, _, cx| {
                        s.close_sheet(cx);
                        s.hub.notice = Some("Flashcard added to Reading.".into())
                    },
                );
                Ok(())
            }),
            w,
            cx,
        )
    }
}

#[core::prelude::v1::test]
fn retention_preserves_timestamp_and_annotation() {
    let body = card_input(
        &json!({"id":"mark","locator":{"start_sec":125.9},"source_kind":"video","source_id":"item"}),
        "When?",
        "Now",
    );
    assert_eq!(body["hint"], "At 2:05");
    assert_eq!(body["annotation_id"], "mark");
    assert_eq!(card_source(&body).as_deref(), Some("/library/item"));
}

#[core::prelude::v1::test]
fn retention_locates_edited_answers_and_shifted_quotes() {
    let chunks = vec![
        ("".into(), "Before".into(), Value::Null),
        ("".into(), "After edits".into(), Value::Null),
    ];
    let mut saved = card_input(
        &json!({"locator":{"paragraph":1}}),
        "Question",
        "Changed answer",
    );
    assert_eq!(study_passage(&chunks, &saved, None), Some(1));
    saved["back"] = json!("Before");
    assert_eq!(study_passage(&chunks, &saved, None), Some(0));
    let pdf = card_input(
        &json!({"source_kind":"pdf","source_id":"/api/v1/library/item/content","locator":{"page_index":6}}),
        "Q",
        "A",
    );
    assert!(card_source(&pdf).unwrap().ends_with("&page=7"));
}
