use super::*;
#[core::prelude::v1::test]
fn queue_requires_a_nested_card_id() {
    let q = json!({"due":[{"card":{"id":"c","front":"Question","source_id":"a"},"previews":{"good":"2d"}}]});
    assert_eq!(due_card(&q).unwrap()["front"], "Question");
    assert!(due_card(&json!({"due":[{"id":"wrapper","card":{}}]})).is_none());
}
#[core::prelude::v1::test]
fn edit_preserves_keys_and_cost_is_optional() {
    let o = json!({"units":[{"title":"Unit","lessons":[{"key":"a","known":true},{"key":"b"}]}]});
    assert_eq!(
        outline_edit(&o, "b", -1),
        json!({"known":["a"],"units":[{"title":"Unit","lessons":["b","a"]}]})
    );
    assert_eq!(outline_edit(&o, "a", 0)["known"], json!([]));
    for v in ["0", "-1", "NaN", "inf", "no"] {
        assert!(approval(20, 30, v).is_err())
    }
    assert_eq!(approval(20, 30, " 1.25 ").unwrap()["max_cost_usd"], 1.25);
    assert!(approval(20, 30, "").unwrap().get("max_cost_usd").is_none())
}
