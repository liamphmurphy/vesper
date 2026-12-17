//! Live folds matching starts and completions. Trace keeps every original payload.
use super::*;
use crate::shell::style as hig;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, LINE, ORANGE, RED, SOFT, VIOLET};

pub(super) struct Call<'a> {
    first: &'a Value,
    last: &'a Value,
}

fn millis(v: &Value, key: &str) -> Option<i64> {
    Some(
        field(v, key)
            .parse::<jiff::Timestamp>()
            .ok()?
            .as_millisecond(),
    )
}
fn elapsed(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.)
    }
}
fn identity(e: &Value) -> Option<String> {
    let p = &e["payload"];
    let id = ["call_id", "tool_call_id", "tool_use_id", "id"]
        .iter()
        .map(|k| &p[*k])
        .find(|v| v.is_number() || v.as_str().is_some_and(|s| !s.is_empty()))?;
    let turn = e.get("turn_seq").unwrap_or(&p["turn_seq"]);
    Some(format!("{turn}:{}:{id}", p["script_id"]))
}
pub(super) fn group(events: &[Value]) -> Vec<Call<'_>> {
    let mut rows: Vec<Call<'_>> = vec![];
    let mut pending = BTreeMap::<String, usize>::new();
    let scripts = events
        .iter()
        .filter(|v| v["type"] == "script" && !field(&v["payload"], "tool").is_empty())
        .filter_map(|v| v["payload"]["script_id"].as_str())
        .collect::<BTreeSet<_>>();
    for e in events {
        let p = &e["payload"];
        let kind = field(e, "type");
        if !matches!(kind, "tool_call" | "tool_result" | "script" | "error") {
            continue;
        }
        if kind == "script"
            && p["call_id"].is_null()
            && field(p, "tool").is_empty()
            && scripts.contains(field(p, "script_id"))
            && field(p, "error").is_empty()
        {
            continue;
        }
        if kind != "error"
            && let Some(key) = identity(e)
        {
            let finish = kind == "tool_result" || p["done"] == true;
            if finish && let Some(i) = pending.remove(&key) {
                rows[i].last = e;
                continue;
            }
            if !finish {
                pending.insert(key, rows.len());
            }
        }
        rows.push(Call { first: e, last: e });
    }
    rows
}
impl Call<'_> {
    pub(super) fn is_call(&self) -> bool {
        self.first["type"] != "error"
    }
    fn failed(&self) -> bool {
        let p = &self.last["payload"];
        self.last["type"] == "error"
            || p["is_error"] == true
            || p["success"] == false
            || (p["done"] == true && p["ok"] == false)
            || p["exit_code"].as_i64().is_some_and(|n| n != 0)
            || !field(p, "error").is_empty()
            || p["error"].is_object()
    }
    fn duration(&self) -> Option<u64> {
        let p = &self.last["payload"];
        p["duration_ms"]
            .as_u64()
            .or_else(|| p["elapsed_ms"].as_u64())
            .or_else(|| {
                if std::ptr::eq(self.first, self.last) {
                    return None;
                }
                (millis(self.last, "at")? - millis(self.first, "at")?)
                    .try_into()
                    .ok()
            })
    }
    fn payload(&self) -> Value {
        let mut data = self.first["payload"].clone();
        if !std::ptr::eq(self.first, self.last)
            && let (Some(a), Some(b)) = (data.as_object_mut(), self.last["payload"].as_object())
        {
            for (key, val) in b {
                if !val.is_null() {
                    a.insert(key.clone(), val.clone());
                }
            }
        }
        if let Some(raw) = data["args"].as_str()
            && let Ok(v @ (Value::Object(_) | Value::Array(_))) = serde_json::from_str(raw)
        {
            data["args"] = v;
        }
        data
    }
}
fn glyph(tool: &str) -> (Glyph, u32) {
    if tool.contains("page") || tool.contains("knowledge") {
        (Glyph::BookOpen, VIOLET)
    } else if tool.starts_with("code_") {
        (Glyph::Braces, BLUE)
    } else if tool.contains("search") {
        (Glyph::Search, ORANGE)
    } else if tool.contains("write") || tool.contains("edit") {
        (Glyph::FileText, GREEN)
    } else {
        (Glyph::SquareTerminal, ORANGE)
    }
}
fn detail(key: &str, data: &Value) -> Div {
    let text = serde_json::to_string_pretty(data).unwrap_or_default();
    let body = short(&text, 20000);
    let copy = Button::new(format!("copy-{key}"))
        .ghost()
        .small()
        .icon(style::icon(Glyph::Copy, MUTED, 14.))
        .tooltip("Copy JSON")
        .accessibility_label("Copy JSON")
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())));
    stack()
        .gap_0()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(hig::CHROME))
        .child(
            row()
                .h(px(34.))
                .px_3()
                .gap_2()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(style::icon(Glyph::Braces, MUTED, 13.))
                .child(muted("JSON"))
                .child(div().flex_1())
                .child(copy),
        )
        .child(
            div()
                .p_3()
                .font_family("Menlo")
                .text_size(px(11.5))
                .line_height(px(21.))
                .text_color(rgb(crate::shell::TEXT))
                .child(style::json_text(body)),
        )
}
impl Review {
    pub(in crate::shell) fn retry_available(&self, doc: &Document) -> bool {
        matches!(field(self.get("chat"), "state"), "failed" | "error")
            && doc.existing.as_deref() == Some(self.chat.as_str())
            && !doc.mutating
            && !doc.archived
            && doc.session.as_ref().is_some_and(Session::ready)
            && doc.items.iter().any(|m| m.role == "user")
    }
    pub(super) fn live_header(
        &self,
        doc: &Document,
        count: usize,
        cx: &mut Context<Workspace>,
    ) -> Div {
        let run = &self.get("run")["run"];
        let state = field(self.get("chat"), "state");
        let (label, color, g) = match state {
            "idle" if matches!(field(run, "state"), "done" | "completed" | "succeeded") => {
                ("Completed", GREEN, Glyph::CircleCheck)
            }
            "idle" => ("Idle", SOFT, Glyph::Clock),
            "failed" | "error" => ("Failed", RED, Glyph::CircleX),
            "running" => ("Running", BLUE, Glyph::Activity),
            "completed" | "done" | "succeeded" | "finished" => {
                ("Completed", GREEN, Glyph::CircleCheck)
            }
            "cancelled" | "canceled" => ("Cancelled", ORANGE, Glyph::CircleAlert),
            "" => return div(),
            other => (other, SOFT, Glyph::Activity),
        };
        let duration = run["duration_ms"]
            .as_u64()
            .or_else(|| {
                (millis(run, "finished_at")? - millis(run, "started_at")?)
                    .try_into()
                    .ok()
            })
            .or_else(|| run["harness_ms"].as_u64());
        let can_retry = self.retry_available(doc);
        row()
            .gap_2()
            .mb_3()
            .child(style::badge(label.to_owned(), color, g))
            .when_some(duration, |d, ms| d.child(muted(elapsed(ms))))
            .when(count > 0, |d| {
                d.child(muted(format!(
                    "·   {count} call{}",
                    if count == 1 { "" } else { "s" }
                )))
            })
            .child(div().flex_1())
            .when(label == "Failed", |d| {
                d.child(
                    Button::new("retry-inspector")
                        .small()
                        .h(px(30.))
                        .icon(style::icon(Glyph::RotateCw, TEXT, 13.))
                        .label("Retry")
                        .tooltip("Retry last turn…")
                        .disabled(!can_retry)
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.pages[ws.nav.current()].prompt = Some(actions::Prompt::Retry);
                            cx.notify()
                        })),
                )
            })
    }
    pub(super) fn live_events(
        &self,
        calls: Vec<Call<'_>>,
        still: bool,
        cx: &mut Context<Workspace>,
    ) -> Div {
        let mut v = stack().gap(px(16.)).child(
            row()
                .flex_wrap()
                .justify_between()
                .child(heading("Recent activity"))
                .child(muted("Latest first")),
        );
        if calls.is_empty() && self.pending == 0 {
            return v.child(muted("No recorded activity."));
        }

        let end = calls.len().min(8);
        for (i, call) in calls.into_iter().rev().take(end).enumerate() {
            let first = &call.first["payload"];
            let last = &call.last["payload"];
            let name = first["tool"]
                .as_str()
                .or_else(|| last["tool"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| field(call.first, "type"));
            let raw = first
                .get("args")
                .or_else(|| first.get("input"))
                .unwrap_or(&last["args"]);
            let parsed = raw
                .as_str()
                .filter(|s| s.len() <= 8192)
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            let args = parsed.as_ref().unwrap_or(raw);
            let desc = [
                "ref",
                "path",
                "file_path",
                "symbol",
                "query",
                "command",
                "title",
                "name",
            ]
            .iter()
            .map(|k| field(args, k))
            .find(|s| !s.is_empty())
            .unwrap_or_default();
            let failed = call.failed();
            let key = format!(
                "tool-{}-{}",
                field(&self.get("run")["run"], "id"),
                call.first["seq"].as_u64().unwrap_or(i as u64)
            );
            let open = self.expanded.contains(&key);
            let (g, c) = glyph(name);
            let (status, ink) = if failed {
                (Glyph::CircleX, RED)
            } else if last["done"] == true || call.last["type"] == "tool_result" {
                (Glyph::CircleCheck, GREEN)
            } else {
                (Glyph::Clock, SOFT)
            };
            let mut line = row()
                .id(key.clone())
                .role(Role::Button)
                .tab_index(0)
                .aria_label(format!("Tool details · {name}"))
                .focus(|v| v.bg(rgb(hig::SELECTED)))
                .gap_2()
                .min_h(px(37.))
                .rounded_md()
                .cursor_pointer()
                .hover(|d| d.bg(rgb(hig::HOVER)))
                .child(
                    stack()
                        .gap_0()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(short(name, 120)),
                        )
                        .when(!desc.is_empty(), |d| {
                            d.child(muted(short(desc, 120)).truncate())
                        }),
                )
                .when_some(call.duration(), |d, ms| {
                    d.child(
                        muted(elapsed(ms))
                            .font_family("Menlo")
                            .text_size(rems(0.76)),
                    )
                })
                .child(style::icon(status, ink, 13.))
                .child(style::icon(
                    if open {
                        Glyph::ChevronDown
                    } else {
                        Glyph::ChevronRight
                    },
                    MUTED,
                    14.,
                ));
            let token = key.clone();
            line = line.on_click(cx.listener(move |ws, _, _, cx| {
                let r = &mut ws.pages[ws.nav.current()].review;
                if !r.expanded.remove(&token) {
                    r.expanded.insert(token.clone());
                }
                cx.notify()
            }));
            let error = ["error", "message", "summary", "output"]
                .iter()
                .map(|k| field(last, k))
                .find(|s| !s.is_empty());
            let content = stack()
                .min_w_0()
                .flex_1()
                .child(line)
                .when_some(error.filter(|_| failed), |d, msg| {
                    d.child(
                        stack()
                            .gap_1()
                            .p_3()
                            .rounded(px(9.))
                            .border_1()
                            .border_color(rgb(hig::RED))
                            .bg(rgb(hig::NEGATIVE))
                            .text_color(rgb(hig::RED))
                            .text_size(px(12.))
                            .child(short(msg, 420)),
                    )
                })
                .when(open, |d| {
                    d.child(style::enter(
                        format!("open-{key}"),
                        detail(&key, &call.payload()),
                        160,
                        -4.,
                        still,
                    ))
                });
            v = v.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .pt_1()
                            .child(style::icon(g, c, 17.))
                            .when(i + 1 < end, |d| {
                                d.child(div().w(px(1.)).bg(rgb(LINE)).flex_1().mb(px(-16.)))
                            }),
                    )
                    .child(content),
            );
        }
        v
    }
}

#[cfg(feature = "snapshots")]
impl Review {
    pub(in crate::shell) fn mockup(&mut self, branch: bool) {
        self.chat = "mock-review".into();
        self.panel = if branch { Branch } else { Live };
        self.last_mode = self.panel;
        self.data.insert("chat", json!({"state":"failed"}));
        self.data.insert("run",json!({"run":{"id":"test","duration_ms":8200},"events":[
            {"type":"script","seq":1,"payload":{"tool":"read_page","args":{"ref":"Roadmap/Vesper v1.0"},"phase":"result","done":true,"duration_ms":42}},
            {"type":"script","seq":2,"payload":{"tool":"code_callers","args":{"symbol":"global_search"},"done":true,"duration_ms":138}},
            {"type":"script","seq":3,"payload":{"tool":"run_tests","args":{"title":"Global search"},"done":true,"duration_ms":8000,"error":"Search timed out\nNo results returned within 8 seconds."}}
        ]}));
        self.expanded.insert("tool-test-1".into());
        if branch {
            self.data.insert("code-review",json!({"repositories":[{"branch":"feat/global-search","files":[{"path":"toolbar.rs","patch":"@@ 239,5 @@\n match command {\n-  Search => local(),\n+  Search => global(),\n+  Find => in_page(),\n+  Scoped => local(),\n }","additions":3,"deletions":1}]}]}));
            self.expanded.insert("repo-0-file-0".into());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interleaved_scripts_keep_call_zero_and_decode_arguments() {
        let events = json!([
            {"type":"script","payload":{"phase":"start","script_id":"a"}},
            {"type":"script","payload":{"script_id":"a","call_id":0,"tool":"read_page","args":"{\"ref\":\"Hello\"}","done":false}},
            {"type":"script","payload":{"script_id":"b","call_id":0,"tool":"read_page","done":false}},
            {"type":"script","payload":{"script_id":"b","call_id":0,"done":true,"ok":false}},
            {"type":"script","payload":{"script_id":"a","call_id":0,"duration_ms":42,"done":true,"ok":true}}
        ]);
        let calls = group(events.as_array().unwrap());
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].payload()["args"]["ref"], "Hello");
        assert!(!calls[0].failed());
        assert_eq!(calls[0].duration(), Some(42));
        assert!(calls[1].failed());
    }
    #[test]
    fn never_pair_by_name_or_across_turns() {
        let events = json!([
            {"type":"tool_call","turn_seq":1,"payload":{"id":"a","tool":"shell"}},
            {"type":"tool_result","turn_seq":2,"payload":{"id":"a","tool":"shell"}},
            {"type":"tool_call","payload":{"tool":"shell"}},
            {"type":"tool_result","payload":{"tool":"shell"}}
        ]);
        assert_eq!(group(events.as_array().unwrap()).len(), 4);
    }
}
