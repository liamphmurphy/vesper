use super::*;
use crate::shell::style as hig;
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
                            .text_color(rgb(hig::RED)),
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
                        .bg(rgb(hig::NEGATIVE))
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
                        .bg(rgb(hig::POSITIVE))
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
                    .bg(rgb(crate::shell::SURFACE))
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
                                *summary.kind_counts.get("document").unwrap_or(&0) as usize,
                                Pane::Documents,
                                cx,
                            ))
                            .child(shortcut(
                                "home-decks",
                                "Decks",
                                Glyph::Presentation,
                                *summary.kind_counts.get("deck").unwrap_or(&0) as usize,
                                Pane::Decks,
                                cx,
                            ))
                            .child(shortcut(
                                "home-designs",
                                "Designs",
                                Glyph::PenTool,
                                *summary.kind_counts.get("design").unwrap_or(&0) as usize,
                                Pane::Designs,
                                cx,
                            ))
                            .child(shortcut(
                                "home-canvases",
                                "Canvases",
                                Glyph::LayoutGrid,
                                h.vault
                                    .pages
                                    .iter()
                                    .filter(|p| {
                                        p.kind == "canvas"
                                            || (p.kind == "document"
                                                && p.canvas_id
                                                    .as_deref()
                                                    .is_some_and(|s| !s.is_empty()))
                                    })
                                    .count(),
                                Pane::Canvases,
                                cx,
                            ))
                            .child(shortcut(
                                "home-sheets",
                                "Sheets",
                                Glyph::Table,
                                *summary.kind_counts.get("sheet").unwrap_or(&0) as usize,
                                Pane::Sheets,
                                cx,
                            ))
                            .child(shortcut(
                                "home-artifacts",
                                "Artifacts",
                                Glyph::FileCode,
                                data::artifact_rows(&h.artifacts_list, "").len(),
                                Pane::Artifacts,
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
                    .when(hot, |v| v.border_color(rgb(hig::BLUE)))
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
                            .bg(rgb(hig::SELECTED))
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

    fn home_kind_switcher(&self, cx: &mut Cx) -> Div {
        let current = &self.knowledge.home.pane;
        let mut bar = row()
            .flex_wrap()
            .p_1()
            .rounded(px(8.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(LINE));
        for (id, label, pane) in [
            ("kind-sw-doc", "Documents", Pane::Documents),
            ("kind-sw-deck", "Decks", Pane::Decks),
            ("kind-sw-design", "Designs", Pane::Designs),
            ("kind-sw-canvas", "Canvases", Pane::Canvases),
            ("kind-sw-sheet", "Sheets", Pane::Sheets),
            ("kind-sw-artifact", "Artifacts", Pane::Artifacts),
        ] {
            let active = *current == pane;
            let btn = action(id, label, cx, move |ws, w, cx| {
                ws.select_home_pane(pane.clone(), w, cx);
            })
            .debug_selector(move || format!("kn-kind-{label}"));
            bar = bar.child(if active { btn.primary() } else { btn.ghost() });
        }
        bar
    }

    fn home_deck_starter(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let raw_title = h.deck_title.read(cx).value();
        let brief = h.deck_from == "blank" && kn::is_deck_brief(&raw_title);
        let mut themes = row().flex_wrap();
        for (idx, (theme_id, label)) in [
            ("light", "Light"),
            ("dark", "Dark"),
            ("editorial", "Editorial"),
            ("midnight", "Midnight"),
        ]
        .into_iter()
        .enumerate()
        {
            let selected = h.deck_theme == theme_id;
            let btn = action(("deck-theme", idx), label, cx, move |ws, _, _| {
                ws.knowledge.home.deck_theme = theme_id;
            })
            .disabled(h.writing);
            themes = themes.child(if selected { btn.primary() } else { btn.ghost() });
        }

        let mut starters = row().flex_wrap();
        let blank_sel = h.deck_from == "blank";
        let blank_btn = action("deck-from-blank", "Blank", cx, |ws, _, _| {
            ws.knowledge.home.deck_from = "blank".into();
            ws.knowledge.home.outline_error = None;
        })
        .disabled(h.writing);
        starters = starters.child(if blank_sel {
            blank_btn.primary()
        } else {
            blank_btn
        });

        for (i, (key, name, count)) in h.slide_starters.iter().enumerate() {
            let key_cl = key.clone();
            let sel = h.deck_from == *key;
            let label = if *count > 0 {
                format!("{name} ({count})")
            } else {
                name.clone()
            };
            let btn = action(("deck-starter", i), label, cx, move |ws, _, _| {
                ws.knowledge.home.deck_from = key_cl.clone();
                ws.knowledge.home.outline_error = None;
            })
            .disabled(h.writing);
            starters = starters.child(if sel { btn.primary() } else { btn });
        }

        let outline_sel = h.deck_from == "outline";
        let outline_btn = action("deck-from-outline", "Draft from outline", cx, |ws, _, _| {
            ws.knowledge.home.deck_from = "outline".into();
        })
        .disabled(h.writing);
        starters = starters.child(if outline_sel {
            outline_btn.primary()
        } else {
            outline_btn
        });

        let mut block = stack()
            .gap(px(10.))
            .child(muted(
                "Slides you build and present with a persona. Each deck is a page in Knowledge.",
            ))
            .child(
                row()
                    .flex_wrap()
                    .child(input(&h.deck_title, h.writing).min_w(px(220.)))
                    .child(themes)
                    .child(
                        action(
                            "home-new-deck",
                            if brief { "✦ Draft it" } else { "New deck" },
                            cx,
                            Self::home_submit_deck,
                        )
                        .primary()
                        .disabled(h.writing)
                        .debug_selector(|| "kn-start-new-deck".into()),
                    ),
            )
            .child(starters);

        if outline_sel {
            let outline_empty = h.deck_outline.read(cx).value().trim().is_empty();
            block = block.child(
                card().p(px(12.)).child(
                    stack()
                        .child(section("OUTLINE (ONE SLIDE PER TOP-LEVEL LINE)"))
                        .child(Textarea::new(&h.deck_outline).h(px(120.)).disabled(h.writing))
                        .when_some(h.outline_error.clone(), |v, err| {
                            v.child(muted(err).text_color(rgb(hig::RED)))
                        })
                        .child(
                            row()
                                .justify_between()
                                .child(muted(
                                    "Opens with a title slide and prepares the outline for Companion Chat.",
                                ))
                                .child(
                                    action(
                                        "deck-create-outline",
                                        "✦ Create & draft",
                                        cx,
                                        Self::home_submit_deck,
                                    )
                                    .primary()
                                    .disabled(h.writing || outline_empty),
                                ),
                        ),
                ),
            );
        }
        block
    }

    fn home_design_starter(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let prompt = h.design_prompt.read(cx).value();
        let brief = !prompt.trim().is_empty() && kn::is_design_brief(&prompt);
        let mut chips = row().flex_wrap();
        for (idx, (id, label)) in [
            ("blank", "Blank"),
            ("mobile-flow", "Mobile flow"),
            ("web-flow", "Web flow"),
            ("diagram", "Diagram"),
            ("wireframe", "Wireframe"),
        ]
        .into_iter()
        .enumerate()
        {
            chips = chips.child(
                action(("design-starter", idx), label, cx, move |ws, w, cx| {
                    ws.home_create_design(id, String::new(), None, w, cx);
                })
                .disabled(h.writing),
            );
        }
        stack()
            .gap(px(10.))
            .child(muted(
                "App flows, UI wireframes, and vector diagrams you iterate on with a persona.",
            ))
            .child(
                row()
                    .flex_wrap()
                    .child(input(&h.design_prompt, h.writing).min_w(px(220.)))
                    .child(
                        action(
                            "home-new-design",
                            if brief { "✦ Draft it" } else { "New design" },
                            cx,
                            Self::home_submit_design,
                        )
                        .primary()
                        .disabled(h.writing)
                        .debug_selector(|| "kn-start-new-design".into()),
                    ),
            )
            .child(chips)
    }

    fn home_canvas_starter(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        stack()
            .gap(px(10.))
            .child(muted(
                "Collaborative writing canvases and live docs with inline diff review, comment threads, and Promote to Wiki.",
            ))
            .child(
                row()
                    .flex_wrap()
                    .child(input(&h.canvas_prompt, h.writing).min_w(px(220.)))
                    .child(
                        action(
                            "home-new-canvas",
                            "✦ Draft canvas",
                            cx,
                            Self::home_submit_canvas,
                        )
                        .primary()
                        .disabled(h.writing)
                        .debug_selector(|| "kn-start-new-canvas".into()),
                    )
                    .child(action("home-all-canvases", "Open Canvases Studio", cx, |ws, w, cx| {
                        ws.hub_open("/canvases", w, cx);
                    })),
            )
    }

    fn home_sheet_starter(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        stack()
            .gap(px(10.))
            .child(muted(
                "Spreadsheets with live formulas, agent edit proposals, CSV import/export, and inline Knowledge sheet embeds.",
            ))
            .child(
                row()
                    .flex_wrap()
                    .child(input(&h.sheet_title, h.writing).min_w(px(180.)))
                    .child(input(&h.sheet_desc, h.writing).min_w(px(180.)))
                    .child(
                        action(
                            "home-new-sheet",
                            "New sheet",
                            cx,
                            Self::home_submit_sheet_blank,
                        )
                        .primary()
                        .disabled(h.writing)
                        .debug_selector(|| "kn-start-new-sheet".into()),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(
                        action("sheet-starter-blank", "Blank workbook", cx, |ws, w, cx| {
                            ws.home_create_sheet("blank", w, cx)
                        })
                        .disabled(h.writing),
                    )
                    .child(
                        action("sheet-starter-budget", "Budget tracker", cx, |ws, w, cx| {
                            ws.home_create_sheet("budget", w, cx)
                        })
                        .disabled(h.writing),
                    )
                    .child(
                        action("sheet-starter-project", "Project tracker", cx, |ws, w, cx| {
                            ws.home_create_sheet("tracker", w, cx)
                        })
                        .disabled(h.writing),
                    ),
            )
    }

    fn home_browser(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let is_kind_start = matches!(
            h.pane,
            Pane::Documents
                | Pane::Decks
                | Pane::Designs
                | Pane::Canvases
                | Pane::Sheets
                | Pane::Artifacts
        );
        let title = match &h.pane {
            Pane::Documents => "Documents".to_owned(),
            Pane::Decks => "Decks".into(),
            Pane::Designs => "Designs".into(),
            Pane::Canvases => "Canvases".into(),
            Pane::Sheets => "Sheets".into(),
            Pane::Artifacts => "Artifacts".into(),
            Pane::Review => "Suggestions to review".into(),
            Pane::Proposals => "Agent pattern proposals".into(),
            Pane::Inbox => "Inbox".into(),
            Pane::Tag(t) => format!("#{t}"),
            Pane::Orphans => "Orphan pages".into(),
            _ => "Pages with unresolved links".into(),
        };
        let mut page = stack()
            .debug_selector(|| "knowledge-kind-start".into())
            .gap(px(20.))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(heading(title).truncate())
                    .when(is_kind_start, |r| r.child(self.home_kind_switcher(cx)))
                    .child(go("home-return", "Home", Pane::Home, cx).icon(Glyph::ArrowLeft)),
            );
        match h.pane {
            Pane::Documents => {
                page = page.child(
                    stack()
                        .child(muted(
                            "Notes, specs and writing. Each is a page, filed in whatever folder you put it in.",
                        ))
                        .child(self.home_starter(cx))
                        .child(self.home_templates(cx)),
                );
            }
            Pane::Decks => page = page.child(self.home_deck_starter(cx)),
            Pane::Designs => page = page.child(self.home_design_starter(cx)),
            Pane::Canvases => page = page.child(self.home_canvas_starter(cx)),
            Pane::Sheets => page = page.child(self.home_sheet_starter(cx)),
            Pane::Artifacts => return page.child(self.home_artifacts(cx)),
            _ => {}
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
        .when(
            h.pane == Pane::Canvases && !h.canvases_list.is_empty(),
            |v| {
                let q = h.filter.read(cx).value().trim().to_ascii_lowercase();
                let items: Vec<&Value> = h
                    .canvases_list
                    .iter()
                    .filter(|c| {
                        q.is_empty()
                            || c["title"]
                                .as_str()
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .contains(&q)
                    })
                    .collect();
                let mut extra = stack()
                    .gap_1()
                    .child(section(format!("CHAT CANVASES ({})", items.len())));
                for (i, cv) in items.into_iter().take(30).enumerate() {
                    let cid = cv["id"].as_str().unwrap_or("").to_owned();
                    let ctitle = cv["title"].as_str().unwrap_or("Untitled canvas").to_owned();
                    extra = extra.child(
                        card()
                            .id(("home-cv-row", i))
                            .debug_selector(move || format!("kn-canvas-row-{i}"))
                            .p_2()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(HOVER)))
                            .child(
                                row()
                                    .child(
                                        Icon::new(Glyph::LayoutGrid)
                                            .size(px(14.))
                                            .text_color(rgb(DIM)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(ctitle),
                                    ),
                            )
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                if valid(&cid) {
                                    ws.hub_open(&format!("/canvases/{cid}"), w, cx);
                                }
                            })),
                    );
                }
                v.child(extra)
            },
        )
        .when(
            h.pane == Pane::Sheets && !h.workbooks_list.is_empty(),
            |v| {
                let q = h.filter.read(cx).value().trim().to_ascii_lowercase();
                let items: Vec<&Value> = h
                    .workbooks_list
                    .iter()
                    .filter(|wb| {
                        q.is_empty()
                            || wb["title"]
                                .as_str()
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .contains(&q)
                    })
                    .collect();
                let mut extra = stack()
                    .gap_1()
                    .child(section(format!("WORKBOOKS ({})", items.len())));
                for (i, wb) in items.into_iter().take(30).enumerate() {
                    let wid = wb["id"].as_str().unwrap_or("").to_owned();
                    let wtitle = wb["title"]
                        .as_str()
                        .unwrap_or("Untitled workbook")
                        .to_owned();
                    extra = extra.child(
                        card()
                            .id(("home-wb-row", i))
                            .p_2()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(HOVER)))
                            .child(
                                row()
                                    .child(
                                        Icon::new(Glyph::Table).size(px(14.)).text_color(rgb(DIM)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(wtitle),
                                    ),
                            )
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                if valid(&wid) {
                                    ws.hub_open(&format!("/sheets/{wid}"), w, cx);
                                }
                            })),
                    );
                }
                v.child(extra)
            },
        )
        .when(results.len() > h.visible, |v| {
            v.child(action("home-more", "Show more", cx, |ws, _, _| {
                ws.knowledge.home.visible += 50
            }))
        })
    }

    /// Specs, ADRs, reports and mockups personas wrote in chats. They open in
    /// the artifact viewer, which keeps their versions and review state.
    fn home_artifacts(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let total = data::artifact_rows(&h.artifacts_list, "").len();
        let rows = data::artifact_rows(&h.artifacts_list, &h.filter.read(cx).value());
        let mut list = stack().gap_1();
        if rows.is_empty() {
            list = list.child(muted(if !h.filter.read(cx).value().trim().is_empty() {
                "No matching artifacts."
            } else {
                "No artifacts yet. Personas save specs, ADRs, reports and mockups here."
            }));
        }
        for (i, row_data) in rows.into_iter().take(h.visible).enumerate() {
            let id = row_data.id;
            list = list.child(
                card()
                    .id(("home-artifact-row", i))
                    .debug_selector(move || format!("kn-artifact-row-{i}"))
                    .p_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(HOVER)))
                    .child(
                        row()
                            .child(
                                Icon::new(Glyph::FileCode)
                                    .size(px(14.))
                                    .text_color(rgb(DIM)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(row_data.title),
                            )
                            .child(muted(row_data.detail)),
                    )
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.hub_open(&format!("/artifacts/{id}"), w, cx);
                    })),
            );
        }
        stack()
            .gap(px(12.))
            .child(muted(
                "Specs, ADRs, reports and mockups your personas wrote. Each keeps its versions and review history.",
            ))
            .child(
                row()
                    .child(section(format!("{total} ARTIFACTS")))
                    .child(input(&h.filter, false)),
            )
            .child(list)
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
                    .border_color(rgb(hig::RAISED))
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
        ws.quick_capture(w, cx);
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
        .on_click(cx.listener(move |ws, _, w, cx| {
            ws.select_home_pane(pane.clone(), w, cx);
        }))
}
