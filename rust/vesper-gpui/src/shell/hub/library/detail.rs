use super::*;
use crate::shell::style as hig;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

fn file_preview(v: &Value) -> String {
    let mut text = match field(v, "kind") {
        "text" => array(v, "lines")
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        "table" => array(v, "rows")
            .iter()
            .filter_map(Value::as_array)
            .map(|cells| {
                cells
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("    ")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "zip" => array(v, "entries")
            .iter()
            .map(|e| field(e, "name"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => "Save a copy to view the contents.".into(),
    };
    if v["truncated"] == true {
        text.push_str("\n… Preview truncated.")
    }
    text
}
fn reader_start(saved: &Value, lines: &[Value], total: usize) -> usize {
    let p = &saved["position"];
    if let Some(i) = p["paragraph"].as_u64() {
        return (i as usize).min(total.saturating_sub(1));
    }
    if let Some(sec) = p["timestamp_sec"].as_f64().filter(|_| !lines.is_empty()) {
        return lines
            .partition_point(|v| v["start"].as_f64().unwrap_or_default() <= sec)
            .saturating_sub(1);
    }
    let percent = p["percent"]
        .as_f64()
        .or_else(|| saved["percent"].as_f64())
        .unwrap_or_default();
    ((percent * total as f64 / 100.) as usize).min(total.saturating_sub(1))
}
fn reader_progress(start: usize, total: usize, fraction: f64) -> f64 {
    let start = start as f64 / total.max(1) as f64;
    ((start + (1. - start) * fraction) * 100.).clamp(0., 100.)
}
#[core::prelude::v1::test]
fn progress_resumes_swift_positions() {
    assert_eq!(reader_start(&json!({"position":{"percent":75}}), &[], 8), 6);
    assert_eq!(
        reader_start(
            &json!({"position":{"timestamp_sec":13}}),
            &[json!({"start":0}), json!({"start":10})],
            2
        ),
        1
    );
    assert_eq!(reader_progress(0, 8, 0.75), 75.);
    assert_eq!(reader_progress(4, 8, 0.5), 75.);
    assert_eq!(reader_progress(4, 8, 1.), 100.);
}
fn ink_color(name: &str) -> u32 {
    match name {
        "green" => hig::GREEN,
        "blue" => hig::BLUE,
        "purple" => hig::VIOLET,
        "pink" => hig::RED,
        _ => hig::ORANGE,
    }
}
fn reader_kind(it: &Value) -> &'static str {
    if field(it, "video_id").is_empty() {
        "web"
    } else {
        "video"
    }
}
fn cue_url(source: &Value) -> Option<url::Url> {
    let sec = source["locator"]["start_sec"].as_f64()?;
    let mut url = url::Url::parse(field(source, "source_url")).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let pairs: Vec<_> = url
        .query_pairs()
        .filter(|(k, _)| k != "t" && k != "start")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    url.query_pairs_mut()
        .clear()
        .extend_pairs(pairs)
        .append_pair("t", &format!("{}s", sec as u64));
    Some(url)
}

impl Workspace {
    pub(in crate::shell::hub) fn open_library_item(
        &mut self,
        it: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.open_asset(it, false, w, cx)
    }
    pub(super) fn open_from_gallery(&mut self, it: Value, w: &mut Window, cx: &mut Cx) {
        self.open_asset(it, true, w, cx)
    }
    fn open_asset(&mut self, it: Value, autoplay: bool, w: &mut Window, cx: &mut Cx) {
        let id = string(&it, "id");
        if !valid(&id) {
            return;
        }
        let l = &mut self.hub.library;
        l.close_detail();
        if self.pane_width < 740. {
            l.inspector = None;
        }
        self.hub.confirmation = None;
        l.study_target = None;
        l.archive_folder.clear();
        l.positions.entry(id.clone()).or_default();
        l.name.update(cx, |v, cx| v.set_value(title(&it), w, cx));
        l.structured = Value::Null;
        l.preview = ["summary", "note", "content"]
            .into_iter()
            .map(|k| field(&it, k))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let kind = field(&it, "kind");
        let inline = !l.projects && media::kind(&it).is_some();
        let load = kind == "file" && !inline;
        if load {
            l.preview = "Loading preview…".into()
        }
        l.detail = Some(it);
        l.filtered_position = ScrollHandle::new();
        self.hub
            .library
            .cues
            .update(cx, |v, cx| v.set_value("", w, cx));
        for k in ["Reader", "Highlights", "Reader position"] {
            self.hub.pending.remove(k);
            self.hub.failed.retain(|name| *name != k);
        }
        self.hub.data.remove("Reader");
        self.hub.data.remove("Reader position");
        self.hub.data.remove("Highlights");
        if inline {
            self.load_media(1, autoplay, w, cx);
        }
        if load {
            self.request(
                Method::GET,
                format!("/api/v1/library/{id}/preview"),
                None,
                w,
                cx,
                move |ws, r, _, _| {
                    let l = &mut ws.hub.library;
                    if l.detail.as_ref().is_some_and(|v| v["id"] == id) {
                        l.structured = r.as_ref().ok().cloned().unwrap_or_default();
                        l.preview = r
                            .as_ref()
                            .map(file_preview)
                            .unwrap_or_else(|e| e.to_string());
                    }
                },
            )
        }
        cx.notify()
    }
    pub(in crate::shell::hub) fn read_link(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(it) = self.hub.library.detail.as_ref() else {
            return;
        };
        let id = string(it, "id");
        let kind = reader_kind(it);
        let resource = if kind == "web" {
            "article"
        } else {
            "transcript"
        };
        self.fetch_hub(
            "Reader position",
            format!("reader/progress?source_kind={kind}&source_id={id}"),
            w,
            cx,
        );
        self.fetch_hub("Reader", format!("reader/{resource}?item_id={id}"), w, cx);
        self.fetch_hub(
            "Highlights",
            format!("reader/annotations?source_kind={kind}&source_id={id}&limit=200"),
            w,
            cx,
        );
        cx.notify()
    }
    fn link_reader(&self, it: &Value, cx: &mut Cx) -> Div {
        let mut body = stack().gap_2();
        if self.hub.pending.contains_key("Reader")
            || self.hub.pending.contains_key("Reader position")
        {
            return body.child(muted("Loading reader…"));
        }
        if self.hub.failed.contains(&"Reader") {
            return body.child(muted("Couldn’t open this article or transcript."));
        }
        let id = string(it, "id");
        let data = self.hub.data("Reader");
        if data.is_null() {
            return body;
        }
        let l = &self.hub.library;
        // Highlights are Reader's and flashcards Learn's; with either off,
        // reading stays and its buttons go.
        let highlights = self.feature_on(crate::shell::features::READER);
        let cards = self.feature_on(crate::shell::features::LEARNING);
        let mut tools = row()
            .flex_wrap()
            .child(
                button("reader-smaller", "A−")
                    .disabled(l.text_size <= 12)
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.hub.library.text_size -= 1;
                        cx.notify()
                    })),
            )
            .child(
                button("reader-larger", "A+")
                    .disabled(l.text_size >= 24)
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.hub.library.text_size += 1;
                        cx.notify()
                    })),
            )
            .child(
                button("typeface", if l.serif { "Sans serif" } else { "Serif" }).on_click(
                    cx.listener(|s, _, _, cx| {
                        s.hub.library.serif ^= true;
                        cx.notify()
                    }),
                ),
            )
            .when(highlights, |v| {
                v.child(
                    button(
                        "show-notes",
                        if l.hide_notes {
                            "Show notes"
                        } else {
                            "Hide notes"
                        },
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.hub.library.hide_notes ^= true;
                        cx.notify()
                    })),
                )
            });
        let inks: &[&'static str] = if highlights {
            &["yellow", "green", "blue", "pink", "purple"]
        } else {
            &[]
        };
        for &ink in inks {
            tools = tools.child(
                button(ink, if l.ink == ink { "◉" } else { "●" })
                    .tooltip(format!("Highlight in {ink}"))
                    .text_color(rgb(ink_color(ink)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.hub.library.ink = ink;
                        cx.notify()
                    })),
            )
        }
        body = body.child(tools);
        let next = field(self.hub.data("Highlights"), "next");
        let failed = self.hub.failed.contains(&"Highlights");
        if highlights && (failed || valid(next)) {
            let cursor = if valid(next) {
                format!("&before={next}")
            } else {
                String::new()
            };
            let path = format!(
                "reader/annotations?source_kind={}&source_id={id}&limit=200{cursor}",
                reader_kind(it)
            );
            body = body.child(
                button(
                    "more-highlights",
                    if failed {
                        "Retry highlights"
                    } else {
                        "Older highlights"
                    },
                )
                .disabled(self.hub.pending.contains_key("Highlights"))
                .on_click(
                    cx.listener(move |s, _, w, cx| s.fetch_hub("Highlights", path.clone(), w, cx)),
                ),
            );
        }
        for (i, a) in self
            .hub
            .rows("Highlights", "annotations")
            .iter()
            .enumerate()
            .filter(|(_, v)| highlights && !l.hide_notes && v["source_id"] == id)
        {
            let key = string(a, "id");
            body = body.child(
                row()
                    .child(
                        muted(format!("{} {}", field(a, "quote"), field(a, "note")))
                            .text_color(rgb(ink_color(field(a, "color"))))
                            .flex_1(),
                    )
                    .when(cards, |v| {
                        let a = a.clone();
                        v.child(button(("study-highlight", i), "Flashcard…").on_click(
                            cx.listener(move |s, _, w, cx| s.study_card(a.clone(), w, cx)),
                        ))
                    })
                    .child(
                        button(("erase-highlight", i), "Remove…")
                            .disabled(!valid(&key))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.ask(
                                    "Remove this highlight?".into(),
                                    Method::DELETE,
                                    format!("reader/annotations/{key}"),
                                    None,
                                    cx,
                                )
                            })),
                    ),
            )
        }
        let chunks = if reader_kind(it) == "video" {
            array(data, "lines")
                .iter()
                .map(|v| {
                    let start = v["start"].as_f64().unwrap_or_default();
                    let end = start + v["dur"].as_f64().unwrap_or_default();
                    let locator = json!({"start_sec":start,"end_sec":end});
                    (string(v, "timestamp"), string(v, "text"), locator)
                })
                .collect::<Vec<_>>()
        } else {
            let text = field(data, "markdown");
            let total = text.split("\n\n").count().max(1);
            text.split("\n\n")
                .enumerate()
                .map(|(i, text)| {
                    (
                        String::new(),
                        text.into(),
                        json!({"percent":reader_progress(i,total,0.),"paragraph":i}),
                    )
                })
                .collect()
        };
        if let Some(target) = self.hub.library.study_target.as_ref() {
            let mark = self
                .hub
                .rows("Highlights", "annotations")
                .iter()
                .find(|a| a["id"].is_string() && a["id"] == target["annotation_id"]);
            let passage = study::study_passage(
                &chunks,
                target,
                mark.or_else(|| target["quote"].is_string().then_some(target)),
            );
            let mut focus = card().child(
                row()
                    .child(label(if target["quote"].is_string() {
                        "Highlight"
                    } else {
                        "Flashcard source"
                    }))
                    .child(
                        button("all-passages", "Show full reader").on_click(cx.listener(
                            |s, _, _, cx| {
                                s.hub.library.study_target = None;
                                cx.notify()
                            },
                        )),
                    ),
            );
            if let Some(i) = passage {
                for (j, (stamp, text, _)) in chunks
                    .iter()
                    .enumerate()
                    .take(i + 2)
                    .skip(i.saturating_sub(1))
                {
                    focus = focus.child(
                        div()
                            .when(i == j, |v| v.text_color(rgb(hig::ORANGE)))
                            .child(format!("{stamp} {text}")),
                    );
                }
            } else {
                focus = focus.child(muted(
                    "This passage could not be located in the current source.",
                ));
            }
            return stack().child(focus);
        }
        let total = chunks.len().max(1);
        let start = reader_start(
            self.hub.data("Reader position"),
            array(data, "lines"),
            total,
        );
        if start > 0 {
            body = body.child(
                button(
                    "begin-reader",
                    format!("Resume at passage {} · Show from beginning", start + 1),
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    if let Some(item) = &s.hub.library.detail {
                        s.hub
                            .library
                            .positions
                            .entry(string(item, "id"))
                            .or_default()
                            .set_offset(point(px(0.), px(0.)));
                    }
                    s.hub.data.remove("Reader position");
                    cx.notify()
                })),
            )
        }
        let mut query = String::new();
        if reader_kind(it) == "video" {
            let cues = &self.hub.library.cues;
            query = cues.read(cx).value().trim().to_lowercase();
            let count = chunks
                .iter()
                .filter(|(_, t, _)| t.to_lowercase().contains(&query))
                .count();
            body = body.child(
                row()
                    .child(Input::new(cues).aria_label("Search transcript"))
                    .child(muted(format!("{count} of {}", chunks.len()))),
            );
        }
        let paragraphs=chunks.into_iter().enumerate().skip(if query.is_empty(){start}else{0}).filter(|(_,(_,t,_))|t.to_lowercase().contains(&query)).map(|(i,(stamp,quote,locator))|{
            let value=json!({
                "source_kind":reader_kind(it),"source_id":id,"source_title":title(it),
                "source_url":field(it,"url"),"quote":quote,"note":"","color":l.ink,"locator":locator
            });
            let seek=cue_url(&value);
            let card_data=value.clone();
            let passage=value.clone();
            let more=button(("passage",i),"Passage…").on_click(cx.listener(move |s,_,w,cx|s.reader_passage(passage.clone(),i,total,w,cx)));

            let highlight=button(("highlight",i),"Highlight").on_click(cx.listener(move|s,_,w,cx|{
                s.hub_write(Method::POST,"reader/annotations".into(),Some(value.clone()),w,cx)
            }));
            row().items_start().when(!stamp.is_empty(),|v|if let Some(url)=seek {
                v.child(button(("play-cue",i),stamp).on_click(move|_,_,cx|cx.open_url(url.as_str())))
            }else{v.child(muted(stamp))})
                .child(div().flex_1().min_w_0().text_size(px(l.text_size as f32)).line_height(px(l.text_size as f32*1.55)).when(l.serif,|v|v.font_family("Georgia")).child(quote)).child(more).when(highlights,|v|v.child(highlight)).when(cards,|v|v.child(button(("study",i),"Flashcard…").on_click(cx.listener(move|s,_,w,cx|s.study_card(card_data.clone(),w,cx)))))
        });
        body.child(label("Reader")).children(paragraphs)
    }
    pub(super) fn library_detail(&self, it: &Value, cx: &mut Cx) -> Div {
        let l = &self.hub.library;
        let id = string(it, "id");
        let kind = field(it, "kind");
        let mut actions = stack().gap_1().items_start();
        if !l.projects
            && l.kind != "moment"
            && valid(&id)
            && let Some(login) = &self.desktop.login
        {
            let url = format!(
                "{}{}",
                login.profile.url.trim_end_matches('/'),
                logic::content_path(&id, false)
            );
            let url = if kind == "link" {
                string(it, "url")
            } else {
                url
            };
            actions = actions.child(button("copy-library-url", "Copy link").on_click(
                move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(url.clone())),
            ))
        }
        let chat = string(it, "chat_id");
        if valid(&chat) {
            actions = actions.child(
                button("library-chat", "Open source chat")
                    .icon(Icon::new(Glyph::MessageSquare))
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.hub_open(&format!("/chat/{chat}"), w, cx)),
                    ),
            )
        }
        if l.projects {
            if it["type"] == "note" {
                let key = id.clone();
                actions = actions.child(
                    button("library-note", "Open in Knowledge")
                        .on_click(cx.listener(move |s, _, w, cx| s.open_note(key.clone(), w, cx))),
                )
            }
        } else {
            if kind == "link" {
                let url = string(it, "url");
                let key = id.clone();
                let done = it["link_status"] == "done";
                actions = actions
                    .child(
                        button("open-link", "Open link")
                            .on_click(cx.listener(move |s, _, w, cx| s.hub_open(&url, w, cx))),
                    )
                    .child(
                        button("reader", "Reader")
                            .on_click(cx.listener(|s, _, w, cx| s.read_link(w, cx))),
                    )
                    .child(
                        button("read", if done { "To read" } else { "Mark done" }).on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.hub_write(
                                    Method::PUT,
                                    format!("library/{key}/link-status"),
                                    Some(json!({"status":if done{"to_read"}else{"done"}})),
                                    w,
                                    cx,
                                )
                            }),
                        ),
                    );
            } else if l.kind != "moment" {
                let v = it.clone();
                actions = actions.child(
                    button("save-copy", "Save a copy…")
                        .w_full()
                        .bg(rgb(hig::RAISED))
                        .icon(Icon::new(Glyph::Download))
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.library_download(&v, false, w, cx)),
                        ),
                );
                if cfg!(target_os = "macos")
                    && matches!(
                        media::kind(it),
                        Some(media::Kind::Pdf | media::Kind::Playback)
                    )
                {
                    let v = it.clone();
                    actions = actions.child(button("preview", "Open in viewer").on_click(
                        cx.listener(move |s, _, w, cx| s.library_download(&v, true, w, cx)),
                    ))
                }
                let embed =
                    logic::embed_markdown(&id, it["title"].as_str(), it["filename"].as_str());
                actions = actions.child(button("copy-embed", "Copy embed").on_click(
                    move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(embed.clone())),
                ));
            }
        }
        if kind == "image" {
            let key = id.clone();
            let owner = cx.weak_entity();
            let mut choices = vec![("Me".into(), Some(json!({"role":"self"})))];
            choices.extend(self.personas.iter().map(|p| {
                (
                    p.name.clone(),
                    Some(json!({"role":"persona","persona_id":p.id})),
                )
            }));
            if !it["reference"].is_null() {
                choices.push(("Remove reference".into(), None))
            }
            actions = actions.child(button("reference", "Use as reference…").dropdown_menu(
                move |mut menu, _, _| {
                    for (name, body) in choices.clone() {
                        let owner = owner.clone();
                        let key = key.clone();
                        menu =
                            menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |s, cx| {
                                    s.ask(
                                        if body.is_some() {
                                            format!("Replace the reference image for {name}?")
                                        } else {
                                            "Remove this image as a reference?".into()
                                        },
                                        if body.is_some() {
                                            Method::PUT
                                        } else {
                                            Method::DELETE
                                        },
                                        format!("library/{key}/reference"),
                                        body.clone(),
                                        cx,
                                    )
                                });
                            }))
                    }
                    menu.scrollable(true)
                },
            ));
        }
        if !l.projects {
            let key = id.clone();
            actions = actions.child(
                button("remove-item", "Remove…")
                    .text_color(rgb(hig::RED))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let l = &mut s.hub.library;
                        l.selected.clear();
                        l.selected.click(
                            &key,
                            std::slice::from_ref(&key),
                            KlSelectionModifier::None,
                        );
                        s.delete_selected(cx)
                    })),
            );
        }
        let mut inspector = self.library_info(it);
        if !l.projects && l.kind != "moment" {
            let key = id.clone();
            inspector = inspector.child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&l.name).small().aria_label("Library title")),
                    )
                    .child(
                        button("rename", "Rename").on_click(cx.listener(move |s, _, w, cx| {
                            let name = s.hub.library.name.read(cx).value().trim().to_owned();
                            if !name.is_empty() {
                                s.hub_write(
                                    Method::PATCH,
                                    format!("library/{key}"),
                                    Some(json!({"title":name})),
                                    w,
                                    cx,
                                )
                            }
                        })),
                    ),
            );
        }
        let mut body = stack().gap_4().p_5();
        let inline = !l.projects && media::kind(it).is_some();
        if inline && !l.preview.is_empty() {
            inspector = inspector.child(muted(l.preview.clone()));
        }
        let inspector = inspector.child(actions);
        if inline {
            return self.library_viewer(it, self.library_stage(it, cx), inspector, cx);
        }
        if !l.preview.is_empty() {
            let text = l.preview.clone();
            body = body
                .child(
                    button("copy-library", "Copy text").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                    }),
                )
                .child(match field(&l.structured, "kind") {
                    "table" => {
                        let mut grid = stack().gap_0();
                        for (i, line) in array(&l.structured, "rows").iter().enumerate() {
                            let mut cells = row().gap_0().flex_shrink_0().when(i == 0, |v| {
                                v.bg(rgb(SURFACE)).font_weight(FontWeight::SEMIBOLD)
                            });
                            for (j, col) in line.as_array().into_iter().flatten().enumerate() {
                                let text = col.as_str().unwrap_or_default().to_owned();
                                cells = cells.child(
                                    div()
                                        .id(format!("table-{i}-{j}"))
                                        .w(px(148.))
                                        .flex_shrink_0()
                                        .px_2()
                                        .py_1()
                                        .border_1()
                                        .border_color(rgb(BORDER))
                                        .truncate()
                                        .child(text.clone())
                                        .tooltip(move |w, cx| {
                                            gpui_component::tooltip::Tooltip::new(text.clone())
                                                .build(w, cx)
                                        }),
                                );
                            }
                            grid = grid.child(cells)
                        }
                        stack()
                            .child(div().id("library-table").overflow_x_scroll().child(grid))
                            .when(l.structured["truncated"] == true, |v| {
                                v.child(muted("Preview truncated"))
                            })
                    }
                    "zip" => {
                        // Archive paths are display keys only. Never extract or join to a host path.
                        let prefix = &l.archive_folder;
                        let mut content = stack().gap_2().child(label(if prefix.is_empty() {
                            "Archive".into()
                        } else {
                            prefix.clone()
                        }));
                        if !prefix.is_empty() {
                            let parent = prefix
                                .trim_end_matches('/')
                                .rsplit_once('/')
                                .map(|(p, _)| format!("{p}/"))
                                .unwrap_or_default();
                            content =
                                content.child(button("archive-up", "‹ Up one folder").on_click(
                                    cx.listener(move |s, _, _, cx| {
                                        s.hub.library.archive_folder = parent.clone();
                                        cx.notify()
                                    }),
                                ));
                        }
                        let mut seen = std::collections::BTreeSet::new();
                        for (i, entry) in array(&l.structured, "entries").iter().enumerate() {
                            let Some(name) = field(entry, "name")
                                .strip_prefix(prefix)
                                .filter(|n| !n.is_empty())
                            else {
                                continue;
                            };
                            if let Some((folder, _)) = name.split_once('/') {
                                if seen.insert(folder) {
                                    let next = format!("{prefix}{folder}/");
                                    content = content.child(
                                        button(("archive-folder", i), format!("{folder}/ ›"))
                                            .on_click(cx.listener(move |s, _, _, cx| {
                                                s.hub.library.archive_folder = next.clone();
                                                cx.notify()
                                            })),
                                    )
                                }
                            } else {
                                content = content.child(
                                    row()
                                        .child(hig::icon(Glyph::FileText, MUTED, 15.))
                                        .child(name.to_owned()),
                                );
                            }
                        }
                        content.when(l.structured["truncated"] == true, |v| {
                            v.child(muted("Preview truncated"))
                        })
                    }
                    _ => div().child(l.preview.clone()),
                });
        }
        if kind == "link" {
            body = body.child(self.link_reader(it, cx))
        }
        let content = stack().flex_1().child(
            div()
                .id("library-preview")
                .when_some(
                    l.positions.get(field(it, "id")).filter(|_| {
                        if kind == "link" {
                            !self.hub.data("Reader").is_null()
                                && !self.hub.pending.contains_key("Reader")
                                && !self.hub.pending.contains_key("Highlights")
                                && !self.hub.pending.contains_key("Reader position")
                        } else {
                            l.preview != "Loading preview…"
                        }
                    }),
                    |d, handle| {
                        if kind == "link" && !l.cues.read(cx).value().trim().is_empty() {
                            return d.track_scroll(&l.filtered_position);
                        }
                        let d = d.track_scroll(handle);
                        if kind != "link" || it["link_status"] == "done" || l.study_target.is_some()
                        {
                            return d;
                        }
                        let key = string(it, "id");
                        let source = reader_kind(it);
                        let handle = handle.clone();
                        d.on_scroll(cx.listener(move |s, _, w, cx| {
                            s.save_read_position(source, key.clone(), handle.clone(), w, cx)
                        }))
                    },
                )
                .flex_1()
                .overflow_y_scroll()
                .child(body),
        );
        self.library_viewer(it, content, inspector, cx)
    }
}
impl Workspace {
    fn reader_passage(
        &mut self,
        source: Value,
        index: usize,
        total: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let mut sh = Sheet::new("Reading passage", field(&source, "source_title"))
            .passage(string(&source, "quote"), w, cx)
            .area("Note or question", "", w, cx);
        if let Some(url) = cue_url(&source) {
            sh = sh.action("Play from here", move |s, _, _, cx| {
                cx.open_url(url.as_str());
                s.close_sheet(cx);
                Ok(())
            });
        }
        let note = source.clone();
        let ask = source.clone();
        sh=sh.action("Annotate",move|s,f,w,cx|{
            let mut v=note.clone();if f[0].trim().is_empty(){return Err("Choose some text.".into())}
            v["quote"]=json!(f[0]);v["note"]=json!(f[1]);
            s.sheet_request(Method::POST,"/api/v1/reader/annotations".into(),Some(v),w,cx,|s,_,w,cx|{s.close_sheet(cx);s.read_link(w,cx)});Ok(())
        }).action("Ask in Chat",move|s,f,w,cx|{
            let body=format!("> {}\n\n[{}]({})\n\n{}",f[0].replace('\n',"\n> "),field(&ask,"source_title"),field(&ask,"source_url"),f[1]);
            s.new_in_space(None,w,cx);s.prepare_prompt(s.nav.current(),body,w,cx)
        }).action("Resume here",move|s,_,w,cx|{
            let data=json!({"source_id":source["source_id"],"source_kind":source["source_kind"],"position":{"paragraph":index,"locator":source["locator"]},"percent":reader_progress(index,total,0.)});
            s.sheet_request(Method::PUT,"/api/v1/reader/progress".into(),Some(data),w,cx,|s,v,_,cx|{s.hub.library.scroll_save=None;s.hub.library.positions.entry(string(&v,"source_id")).or_default().set_offset(point(px(0.),px(0.)));s.hub.data.insert("Reader position",v);s.close_sheet(cx)});Ok(())
        });
        self.show_sheet(sh, w, cx)
    }
}
impl Workspace {
    fn save_read_position(
        &mut self,
        kind: &'static str,
        id: String,
        handle: ScrollHandle,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !self.hub.library.cues.read(cx).value().is_empty() {
            return;
        }
        let data = self.hub.data("Reader");
        let lines = array(data, "lines");
        let total = if kind == "video" {
            lines.len()
        } else {
            field(data, "markdown").split("\n\n").count()
        }
        .max(1);
        let base = reader_start(self.hub.data("Reader position"), lines, total);
        let epoch = self.account.epoch;
        self.hub.library.scroll_save=Some(cx.spawn_in(w,async move|weak,cx|{
            cx.background_executor().timer(std::time::Duration::from_millis(450)).await;
            let _=weak.update_in(cx,|s,w,cx|{
                if epoch!=s.account.epoch{return}
                let y=f32::from(handle.offset().y).min(0.);
                let range=f32::from(handle.max_offset().y).abs().max(1.);
                let data=json!({"source_kind":kind,"source_id":id,"position":{"paragraph":base,"offset_y":y},"percent":reader_progress(base,total,(-y/range).clamp(0.,1.) as f64)});
                s.request(Method::PUT,"/api/v1/reader/progress".into(),Some(data),w,cx,|_,_,_,_|{});
            });
        }));
    }
}

#[core::prelude::v1::test]
fn cue_keeps_the_video_and_replaces_stale_start_time() {
    let mut item = json!({"source_url":"https://example.com/watch?v=123&t=2s&start=1","locator":{"start_sec":54.5}});
    assert_eq!(
        cue_url(&item).unwrap().as_str(),
        "https://example.com/watch?v=123&t=54s"
    );
    item["source_url"] = json!("file:///invalid");
    assert!(cue_url(&item).is_none());
}
