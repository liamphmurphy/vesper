use super::*;

#[derive(Default, Clone, Copy)]
pub(in crate::shell::hub::tools) struct ResponseView {
    tab: usize,
    raw: bool,
}

fn formatted(raw: &str, pretty: bool) -> Div {
    if pretty
        && raw.len() < 65536
        && let Ok(value) = read_json(raw)
    {
        div()
            .min_w_0()
            .text_sm()
            .child(hig::json_text(format!("{value:#}")))
    } else {
        lines_view(raw.chars().take(65536).collect::<String>())
    }
    .font_family("Menlo")
}

pub(super) fn response(v: &Value, state: &State, idx: usize, cx: &Cx) -> Div {
    let key = initial(v, "id", &format!("execution-{idx}"));
    let view = state.http_views.get(&key).copied().unwrap_or_default();
    let copy = |id: &str, title: &str, value: String| {
        link(
            format!("response-{idx}-{id}"),
            title,
            cx,
            move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(value.clone())),
        )
    };
    let url = safe_url(field(v, "resolved_url"));
    let code = n(v, "status_code");
    let mut panel = card()
        .gap_2()
        .child(
            row()
                .flex_wrap()
                .child(chip(
                    format!("{code} {}", field(v, "status_text")),
                    if (200..400).contains(&code) {
                        GREEN
                    } else {
                        RED
                    },
                ))
                .child(label(string(v, "method")))
                .child(muted(string(v, "environment_name")))
                .child(muted(format!(
                    "{} ms · {} B",
                    n(v, "duration_ms"),
                    n(v, "size_bytes")
                ))),
        )
        .child(
            row()
                .child(muted(url.clone()).truncate().flex_1())
                .child(copy("url", "Copy URL", url)),
        );
    let error = field(v, "error");
    if !error.is_empty() {
        panel = panel.child(
            row()
                .flex_wrap()
                .child(lines_view(error).text_color(rgb(RED)))
                .child(copy("error", "Copy error", error.into())),
        );
    }
    let mut tabs = strip();
    for (i, label) in ["Body", "Headers", "Sent request"].into_iter().enumerate() {
        let key = key.clone();
        tabs = tabs.child(
            strip_tab(format!("http-tab-{idx}-{i}"), label, view.tab == i).on_click(cx.listener(
                move |ws, _, _, cx| {
                    ws.hub
                        .tools
                        .pages
                        .http_views
                        .entry(key.clone())
                        .or_default()
                        .tab = i;
                    cx.notify();
                },
            )),
        );
    }
    if view.tab == 0 {
        tabs = tabs.child(div().flex_1());
        for (raw, caption) in [(false, "Pretty"), (true, "Raw")] {
            let id = key.clone();
            tabs = tabs.child(
                tab(
                    format!("response-{idx}-{caption}"),
                    caption,
                    view.raw == raw,
                )
                .on_click(cx.listener(move |ws, _, _, cx| {
                    ws.hub
                        .tools
                        .pages
                        .http_views
                        .entry(id.clone())
                        .or_default()
                        .raw = raw;
                    cx.notify()
                })),
            );
        }
        tabs = tabs.child(copy("body", "Copy body", string(v, "response_body")));
    }
    panel = panel.child(tabs);
    if view.tab == 1 {
        return panel.children(headers(&v["response_headers"]).lines().enumerate().map(
            |(n, h)| {
                let value = h.split_once(" · ").map_or(h, |p| p.1);
                row()
                    .flex_wrap()
                    .child(lines_view(h).flex_1())
                    .child(copy(&format!("value-{n}"), "Copy value", value.into()))
                    .child(copy(&format!("line-{n}"), "Copy line", h.into()))
            },
        ));
    }
    if view.tab == 2 {
        let sent = field(v, "request_body");
        let mut actions = row()
            .flex_wrap()
            .child(copy("sent", "Copy sent body", sent.into()));
        if let Ok(json) = read_json(sent) {
            actions = actions.child(copy("json", "Copy JSON", format!("{json:#}")));
        }
        return panel
            .child(lines_view(sent_request(v)))
            .child(actions)
            .child(formatted(sent, true))
            .when(sent.len() >= 65536, |d| {
                d.child(muted("Request preview truncated."))
            });
    }
    let raw = field(v, "response_body");
    panel
        .child(formatted(raw, !view.raw))
        .when(v["response_truncated"] == true || raw.len() >= 65536, |d| {
            d.child(muted("Response preview truncated."))
        })
}
