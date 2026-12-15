use super::*;
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};

impl Workspace {
    pub(in crate::shell) fn knowledge_home(&self, cx: &mut Context<Self>) -> Div {
        let home = &self.knowledge.home;
        let table = home.pane == Pane::Table;
        let mut content = stack().w_full().gap(px(26.));
        if !table {
            content = content.max_w(px(if home.pane == Pane::Home { 780. } else { 920. }));
        }
        if !home.failed.is_empty() {
            content = content.child(
                row()
                    .child(
                        muted(home.failed.join("  ·  "))
                            .flex_1()
                            .text_color(rgb(0xff928b)),
                    )
                    .child(action("home-retry", "Retry", cx, Self::home_load)),
            );
        }
        content = content.child(match home.pane {
            Pane::Home => self.home_dashboard(cx),
            Pane::Bases => self.home_bases(cx),
            Pane::Table => self.home_table(cx),
            _ => self.home_browser(cx),
        });

        let n = home.vault.pages.len();
        let count = if home.loading > 0 {
            "Loading…".into()
        } else if n == 1 {
            "1 page".into()
        } else {
            format!("{n} pages")
        };
        let scroll_id = match home.pane {
            Pane::Home => "home-dashboard",
            Pane::Bases => "home-bases",
            Pane::Table => "home-table",
            _ => "home-browse",
        };
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .flex_1()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .when_some(home.error.clone(), |v, e| {
                v.child(
                    row()
                        .px_3()
                        .py_2()
                        .bg(rgb(0x402928))
                        .child(div().flex_1().child(e))
                        .child(
                            action("home-dismiss", "Dismiss", cx, |ws, _, _| {
                                ws.knowledge.home.error = None
                            })
                            .ghost(),
                        ),
                )
            })
            .when_some(home.notice.clone(), |v, s| {
                v.child(
                    row()
                        .px_3()
                        .py_1()
                        .bg(rgb(0x213529))
                        .child(div().flex_1().child(s))
                        .child(
                            action("home-success", "Dismiss", cx, |ws, _, _| {
                                ws.knowledge.home.notice = None
                            })
                            .ghost(),
                        ),
                )
            })
            .children(self.home_cell_editor(cx))
            .child(
                div()
                    .id(scroll_id)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .w_full()
                            .px(px(if table { 20. } else { 28. }))
                            .py(px(if table { 16. } else { 32. }))
                            .child(content),
                    ),
            )
            .child(
                row()
                    .h(px(25.))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(0x222222))
                    .text_size(px(11.))
                    .text_color(rgb(DIM))
                    .px(px(14.))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child("Your knowledge · private by default"),
                    )
                    .child(count)
                    .child(
                        tool(
                            "Refresh Knowledge home",
                            Icon::new(Glyph::RefreshCw).size(px(12.)),
                        )
                        .w(px(22.))
                        .h(px(22.))
                        .disabled(home.writing)
                        .on_click(cx.listener(|ws, _, w, cx| ws.home_load(w, cx))),
                    ),
            )
    }

    fn home_dashboard(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let summary = &h.vault.summary;
        let now = Zoned::now();
        let greeting = kn::greeting(i32::from(now.hour()));
        let greeting = h
            .vault
            .name
            .as_ref()
            .map_or_else(|| greeting.to_owned(), |n| format!("{greeting}, {n}"));
        let mut page =
            stack()
                .gap(px(26.))
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .child(stack().gap(px(4.)).child(heading(greeting)).child(
                            muted(now.strftime("%A, %B %-d").to_string()).text_size(px(14.)),
                        ))
                        .child(
                            action("home-today", "Today’s note", cx, Self::home_today)
                                .icon(Glyph::Clock)
                                .disabled(h.writing),
                        ),
                )
                .child(
                    stack().gap(px(10.)).child(self.home_starter(cx)).child(
                        row()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(shortcut(
                                "home-docs",
                                "Documents",
                                Glyph::FileText,
                                summary.kind_counts["document"] as usize,
                                Pane::Documents,
                                cx,
                            ))
                            .child(shortcut(
                                "home-inbox",
                                "Inbox",
                                Glyph::Inbox,
                                summary.inbox_captures.len(),
                                Pane::Inbox,
                                cx,
                            ))
                            .child(shortcut(
                                "home-open-bases",
                                "Bases",
                                Glyph::Table,
                                h.vault.bases.len(),
                                Pane::Bases,
                                cx,
                            )),
                    ),
                );
        let mut needs = row().flex_wrap().gap(px(10.));
        let mut empty = true;
        for (id, n, label, link, pane) in [
            (
                "home-review",
                summary.pages_to_review.len(),
                if summary.pages_to_review.len() == 1 {
                    "page with suggestions to review"
                } else {
                    "pages with suggestions to review"
                },
                "Review →",
                Pane::Review,
            ),
            (
                "home-file",
                summary.inbox_captures.len(),
                "inbox captures to file",
                "Open Inbox →",
                Pane::Inbox,
            ),
            (
                "home-proposals",
                summary.agent_proposals.len(),
                "agent pattern proposals",
                "Review →",
                Pane::Proposals,
            ),
        ] {
            if n == 0 {
                continue;
            }
            empty = false;
            let hot = pane == Pane::Review;
            needs = needs.child(
                card()
                    .id(id)
                    .flex_1()
                    .min_w(px(190.))
                    .cursor_pointer()
                    .when(hot, |v| v.border_color(rgb(0x345b83)))
                    .hover(|v| v.bg(rgb(HOVER)))
                    .p(px(14.))
                    .child(
                        stack()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(if hot { ACCENT } else { TEXT }))
                                    .child(n.to_string()),
                            )
                            .child(div().truncate().child(label))
                            .child(
                                muted(link)
                                    .text_color(rgb(ACCENT))
                                    .font_weight(FontWeight::SEMIBOLD),
                            ),
                    )
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.knowledge.home.navigate(pane.clone(), w, cx)
                    })),
            );
        }
        if !empty {
            page = page.child(stack().child(section("NEEDS YOU")).child(needs));
        } else if h.loading > 0 && h.vault.pages.is_empty() {
            page = page.child(
                stack()
                    .child(section("NEEDS YOU"))
                    .child(card().h(px(76.)).p_3().child(muted("Loading pages…"))),
            );
        }
        let clear = empty && h.loading == 0 && h.failed.is_empty();
        if let Some(latest) = &summary.latest_page {
            page = page.child(
                stack()
                    .child(section_title("PICK UP WHERE YOU LEFT OFF", clear))
                    .child(self.home_note_row(latest, &now, true, cx)),
            );
        }
        let mut recent = stack().gap(px(14.)).child(section_title(
            "RECENT",
            clear && summary.latest_page.is_none(),
        ));
        let rows = &summary.other_recent_pages;
        let buckets = rows
            .iter()
            .map(|p| data::edited(&p.updated_at, &now, true).0.to_owned())
            .collect::<Vec<_>>();
        for group in kn::recent_day_groups(rows, &buckets) {
            recent = recent.child(
                stack()
                    .gap(px(2.))
                    .child(section(group.day).pl_2())
                    .children(
                        group
                            .rows
                            .iter()
                            .map(|p| self.home_note_row(p, &now, false, cx)),
                    ),
            );
        }
        if h.vault.pages.is_empty() {
            recent = recent.child(
                muted(if h.loading > 0 {
                    "Loading recent pages…"
                } else if h.failed.is_empty() {
                    "No pages yet. Create a document or capture a thought."
                } else {
                    "No recent pages available."
                })
                .py_3(),
            );
        }
        page.child(recent).child(self.home_overview(cx))
    }

    fn home_starter(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        stack()
            .child(
                row()
                    .flex_wrap()
                    .child(input(&h.title, h.writing).min_w(px(130.)))
                    .child(
                        action(
                            "home-new-document",
                            "New document",
                            cx,
                            Self::home_new_document,
                        )
                        .icon(Glyph::Plus)
                        .primary()
                        .disabled(h.writing)
                        .debug_selector(|| "kn-home-new".into()),
                    )
                    .when(!h.capturing, |r| r.child(capture_button(cx))),
            )
            .when(h.capturing, |v| v.child(self.home_capture_form(cx)))
    }

    fn home_capture_form(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        card()
            .p(px(14.))
            .child(
                stack()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Quick capture"),
                    )
                    .child(muted(
                        "Goes to Inbox. File it later, or let a persona file it for you.",
                    ))
                    .child(Textarea::new(&h.capture).h(px(116.)).disabled(h.writing))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                action("home-cancel-capture", "Cancel", cx, |ws, _, _| {
                                    ws.knowledge.home.capturing = false
                                })
                                .disabled(h.writing),
                            )
                            .child(
                                action(
                                    "home-save-capture",
                                    if h.writing { "Capturing…" } else { "Capture" },
                                    cx,
                                    Self::home_capture,
                                )
                                .primary()
                                .disabled(
                                    h.writing || h.capture.read(cx).value().trim().is_empty(),
                                ),
                            ),
                    ),
            )
            .capture_key_down(cx.listener(|ws, e: &KeyDownEvent, w, cx| {
                let key = &e.keystroke;
                if key.key == "enter" && (key.modifiers.platform || key.modifiers.control) {
                    ws.home_capture(w, cx);
                } else if key.key == "escape" && !ws.knowledge.home.writing {
                    ws.knowledge.home.capturing = false;
                } else {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn home_overview(&self, cx: &mut Cx) -> Div {
        let s = &self.knowledge.home.vault.summary;
        let metrics = s.unresolved_count > 0 || s.orphan_count > 0;
        let details = metrics || !s.top_tags.is_empty();
        let mut overview = stack().gap(px(14.)).child(
            row()
                .justify_between()
                .child(section(if details {
                    "OVERVIEW & TEMPLATES"
                } else {
                    "TEMPLATES"
                }))
                .child(
                    action("home-graph", "Vault graph", cx, Self::show_graph)
                        .ghost()
                        .icon(Glyph::Network),
                ),
        );
        if metrics {
            let mut links = row().flex_wrap();
            for (id, n, label, link, pane) in [
                (
                    "home-unresolved",
                    s.unresolved_count,
                    "unresolved links",
                    "View source pages →",
                    Pane::Unresolved,
                ),
                (
                    "home-orphans",
                    s.orphan_count,
                    "orphan pages",
                    "View orphans →",
                    Pane::Orphans,
                ),
            ] {
                if n == 0 {
                    continue;
                }
                links = links.child(
                    card()
                        .id(id)
                        .p_3()
                        .flex_1()
                        .min_w(px(175.))
                        .cursor_pointer()
                        .hover(|v| v.bg(rgb(HOVER)))
                        .child(
                            stack()
                                .gap_1()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("{n} {label}")),
                                )
                                .child(muted(link).text_color(rgb(ACCENT))),
                        )
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.knowledge.home.navigate(pane.clone(), w, cx)
                        })),
                );
            }
            overview = overview.child(links);
        }
        if !s.top_tags.is_empty() {
            overview = overview.child(
                stack()
                    .child(section("Tags"))
                    .child(row().flex_wrap().gap(px(6.)).children(
                        s.top_tags.iter().enumerate().map(|(i, t)| {
                            let tag = t.tag.clone();
                            action(
                                ("home-tag", i),
                                format!("#{tag} · {}", t.count),
                                cx,
                                move |ws, w, cx| {
                                    ws.knowledge.home.navigate(Pane::Tag(tag.clone()), w, cx)
                                },
                            )
                            .ghost()
                            .rounded_full()
                            .bg(rgb(0x1e334a))
                            .text_color(rgb(ACCENT))
                        }),
                    )),
            );
        }
        overview.child(
            stack()
                .when(details, |v| v.child(section("Templates")))
                .child(self.home_templates(cx)),
        )
    }

    fn home_templates(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        row()
            .flex_wrap()
            .child(
                action("home-blank", "Blank page", cx, Self::home_new_document).disabled(h.writing),
            )
            .child(action("home-daily", "Daily note", cx, Self::home_today).disabled(h.writing))
            .children(h.vault.templates.iter().enumerate().map(|(i, name)| {
                let name = name.clone();
                action(("home-template", i), name.clone(), cx, move |ws, w, cx| {
                    ws.home_template(&name, w, cx)
                })
                .disabled(h.writing)
            }))
    }

    fn home_browser(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let title = match &h.pane {
            Pane::Documents => "Documents".to_owned(),
            Pane::Review => "Suggestions to review".into(),
            Pane::Proposals => "Agent pattern proposals".into(),
            Pane::Inbox => "Inbox".into(),
            Pane::Tag(t) => format!("#{t}"),
            Pane::Orphans => "Orphan pages".into(),
            _ => "Pages with unresolved links".into(),
        };
        let mut page = stack().gap(px(20.)).child(
            row()
                .justify_between()
                .child(heading(title).truncate())
                .child(go("home-return", "Home", Pane::Home, cx).icon(Glyph::ArrowLeft)),
        );
        if h.pane == Pane::Documents {
            page=page.child(stack().child(muted("Notes, specs and writing. Each is a page, filed in whatever folder you put it in."))
                .child(self.home_starter(cx)).child(self.home_templates(cx)));
        }
        let now = Zoned::now();
        let results = h.vault.browse(&h.pane, &h.filter.read(cx).value());
        let mut list = stack().gap_0();
        if results.is_empty() {
            list = list.child(muted(if h.loading > 0 {
                "Loading…"
            } else if !h.filter.read(cx).value().trim().is_empty() {
                "No matching pages."
            } else {
                "No pages here."
            }));
        }
        for note in results.iter().take(h.visible) {
            let id = note.id.clone();
            let mut line = row().child(self.home_note_row(note, &now, false, cx));
            if h.pane == Pane::Inbox {
                line = line.child(
                    action(
                        format!("home-file-{id}"),
                        "File…",
                        cx,
                        move |ws, w, cx| {
                            let h = &mut ws.knowledge.home;
                            h.filing = Some(id.clone());
                            h.folder.update(cx, |s, cx| {
                                s.set_value("", w, cx);
                                s.focus(w, cx);
                            });
                        },
                    )
                    .disabled(h.writing),
                );
            }
            list = list.child(line);
            if h.filing.as_ref() == Some(&note.id) {
                list = list.child(
                    row()
                        .py_2()
                        .child(input(&h.folder, h.writing))
                        .child(
                            action("home-do-file", "File", cx, Self::home_file)
                                .primary()
                                .disabled(
                                    h.writing
                                        || inbox::sanitized_folder(&h.folder.read(cx).value())
                                            .is_empty(),
                                ),
                        )
                        .child(
                            action("home-cancel-file", "Cancel", cx, |ws, _, _| {
                                ws.knowledge.home.filing = None
                            })
                            .disabled(h.writing),
                        ),
                );
            }
        }
        page.child(
            row()
                .child(section(format!("{} PAGES", results.len())))
                .child(input(&h.filter, false))
                .when(h.pane == Pane::Inbox && !h.capturing, |r| {
                    r.child(capture_button(cx))
                }),
        )
        .when(h.pane == Pane::Inbox && h.capturing, |v| {
            v.child(self.home_capture_form(cx))
        })
        .child(list)
        .when(results.len() > h.visible, |v| {
            v.child(action("home-more", "Show more", cx, |ws, _, _| {
                ws.knowledge.home.visible += 50
            }))
        })
    }

    fn home_note_row(
        &self,
        p: &Note,
        now: &Zoned,
        latest: bool,
        cx: &mut Cx,
    ) -> impl IntoElement + use<> {
        let id = p.id.clone();
        let icon = match p.kind.as_str() {
            "deck" => Glyph::Presentation,
            "design" => Glyph::PenTool,
            "sheet" => Glyph::Table,
            _ => Glyph::FileText,
        };
        let title = kn::display_title(p);
        let folder = kn::folder_display(&p.path);
        let time = data::edited(&p.updated_at, now, !latest).1;
        let untitled = kn::is_untitled(&p.title);
        let text = stack().flex_1().gap(px(2.)).child(
            div()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(if latest { 16. } else { 13. }))
                .when(untitled, |v| v.italic().text_color(rgb(MUTED)))
                .child(title),
        );
        let text = if latest {
            text.child(
                muted(if p.summary.is_empty() {
                    "Empty page".to_owned()
                } else {
                    p.summary.clone()
                })
                .text_color(rgb(MUTED))
                .truncate(),
            )
            .child(
                muted(format!("{folder} · edited {time}"))
                    .text_size(px(11.))
                    .truncate(),
            )
        } else {
            text.child(
                muted(if p.summary.is_empty() {
                    format!("{folder} · empty")
                } else if untitled {
                    folder
                } else {
                    format!("{folder} · {}", p.summary)
                })
                .truncate(),
            )
        };
        let target = if p.path.is_empty() { &p.title } else { &p.path };
        let wiki = format!("[[{target}]]");
        let link = format!(
            "{}{}",
            self.account.server.trim_end_matches('/'),
            kn::page_href(&p.id, &p.title)
        );
        row()
            .id(format!("home-note-{id}"))
            .w_full()
            .cursor_pointer()
            .gap(px(10.))
            .when(latest, |r| {
                r.p(px(14.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(LINE))
                    .rounded(px(10.))
            })
            .when(!latest, |r| {
                r.p_2()
                    .rounded(px(6.))
                    .border_b_1()
                    .border_color(rgb(0x2b2b2b))
            })
            .hover(|v| v.bg(rgb(HOVER)))
            .child(
                Icon::new(icon)
                    .size(px(if latest { 16. } else { 14. }))
                    .text_color(rgb(if latest { ACCENT } else { DIM })),
            )
            .child(text)
            .when(p.pending > 0, |r| {
                r.child(muted(format!("{} to review", p.pending)).text_color(rgb(ACCENT)))
            })
            .when(p.audience != "private", |r| {
                r.child(
                    Icon::new(if p.audience == "agent" {
                        Glyph::Cpu
                    } else {
                        Glyph::Users
                    })
                    .size(px(12.))
                    .text_color(rgb(DIM)),
                )
            })
            .when(!latest, |r| r.child(muted(time)))
            .when(latest, |r| {
                r.child(
                    Icon::new(Glyph::ChevronRight)
                        .size(px(14.))
                        .text_color(rgb(ACCENT)),
                )
            })
            .on_click(cx.listener(move |ws, _, w, cx| ws.open_note(id.clone(), w, cx)))
            .context_menu(move |menu, _, _| {
                let wiki = wiki.clone();
                let link = link.clone();
                menu.item(
                    PopupMenuItem::new("Copy [[wikilink]]").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(wiki.clone()))
                    }),
                )
                .item(PopupMenuItem::new("Copy Link").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()))
                }))
            })
    }
}

fn capture_button(cx: &mut Cx) -> Button {
    action("home-capture", "Quick capture", cx, |ws, w, cx| {
        let home = &mut ws.knowledge.home;
        home.capturing = true;
        home.capture.update(cx, |s, cx| s.focus(w, cx));
    })
    .icon(Glyph::Inbox)
}
fn section_title(title: &'static str, clear: bool) -> Div {
    row()
        .flex_wrap()
        .justify_between()
        .child(section(title))
        .when(clear, |r| {
            r.child(
                row()
                    .gap_1()
                    .child(Icon::new(Glyph::Check).size(px(12.)).text_color(rgb(DIM)))
                    .child(muted("Nothing to review or file")),
            )
        })
}
fn shortcut(
    id: &'static str,
    label: &'static str,
    icon: Glyph,
    n: usize,
    pane: Pane,
    cx: &mut Cx,
) -> Stateful<Div> {
    card()
        .id(id)
        .flex_1()
        .min_w(px(145.))
        .h(px(42.))
        .px_3()
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_2()
        .hover(|v| v.bg(rgb(HOVER)))
        .child(Icon::new(icon).size(px(14.)).text_color(rgb(MUTED)))
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
        .child(muted(n.to_string()))
        .on_click(cx.listener(move |ws, _, w, cx| ws.knowledge.home.navigate(pane.clone(), w, cx)))
}
