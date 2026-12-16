use super::*;
use crate::shell::style as hig;

impl Workspace {
    pub(super) fn reset_graph_filters(&mut self, w: &mut Window, cx: &mut Cx) {
        let g = &mut self.knowledge.graph;
        let refetch = g.filter.include_agent;
        g.filter = default_filter();
        g.filter.focus_page_id = self.knowledge.id.clone();
        g.search.update(cx, |input, cx| input.set_value("", w, cx));
        if refetch {
            self.load_graph_network(w, cx);
        } else {
            g.rebuild(cx);
        }
    }

    fn change_graph_filter(&mut self, w: &mut Window, cx: &mut Cx, edit: impl FnOnce(&mut Filter)) {
        let g = &mut self.knowledge.graph;
        let agent = g.filter.include_agent;
        edit(&mut g.filter);
        if agent != g.filter.include_agent {
            self.load_graph_network(w, cx);
        } else {
            g.rebuild(cx);
        }
    }
}

fn toggle(text: &'static str, checked: bool, cx: &Cx, edit: fn(&mut Filter)) -> Stateful<Div> {
    row()
        .id(text)
        .cursor_pointer()
        .rounded_md()
        .py(px(2.))
        .hover(|s| s.bg(rgb(hig::LINE)))
        .child(
            Icon::new(if checked {
                Glyph::SquareCheck
            } else {
                Glyph::Square
            })
            .size(px(15.))
            .text_color(rgb(if checked { ACCENT } else { DIM })),
        )
        .child(text)
        .on_click(cx.listener(move |ws, _, w, cx| ws.change_graph_filter(w, cx, edit)))
}

impl Graph {
    pub(super) fn zoom_controls(&self, cx: &Cx) -> Div {
        let zoom = |label, icon, factor| {
            tool(label, Icon::new(icon).size(px(15.)))
                .small()
                .on_click(cx.listener(move |ws, _, _, cx| {
                    let g = &mut ws.knowledge.graph;
                    g.viewport = g.viewport.zoomed(factor);
                    cx.notify();
                }))
        };
        row()
            .child(zoom("Zoom out", Glyph::ZoomOut, 0.8))
            .child(
                action(
                    "graph-fit",
                    format!("{:.0}%", self.viewport.scale * 100.),
                    cx,
                    |ws, _, _| ws.knowledge.graph.viewport = Viewport::default(),
                )
                .ghost()
                .tooltip("Reset zoom and pan"),
            )
            .child(zoom("Zoom in", Glyph::ZoomIn, 1.25))
            .child(
                tool(
                    "Toggle filters",
                    Icon::new(Glyph::SlidersHorizontal).size(px(15.)),
                )
                .small()
                .text_color(rgb(if self.show_filters { ACCENT } else { TEXT }))
                .on_click(cx.listener(|ws, _, _, cx| {
                    let g = &mut ws.knowledge.graph;
                    g.show_filters = !g.show_filters;
                    cx.notify();
                })),
            )
    }

    pub(super) fn controls(&self, cx: &mut Cx) -> Div {
        let f = &self.filter;
        let mut panel = card()
            .gap(px(10.))
            .child(
                row()
                    .child(Icon::new(Glyph::SlidersHorizontal).size(px(13.)))
                    .child("Filters")
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().flex_1())
                    .child(
                        action(
                            "reset-graph-filters",
                            "Reset",
                            cx,
                            Workspace::reset_graph_filters,
                        )
                        .ghost()
                        .xsmall(),
                    ),
            )
            .child(
                Input::new(&self.search)
                    .prefix(Icon::new(Glyph::Search).size(px(12.)))
                    .small()
                    .cleanable(true),
            );
        let query = self.search.read(cx).value().trim().to_lowercase();
        if !query.is_empty()
            && let Some(Ok(net)) = &self.network
        {
            let mut matches = stack().gap_0();
            let mut found = false;
            for n in net
                .nodes
                .iter()
                .filter(|n| {
                    f.audience.as_ref().is_none_or(|aud| *aud == n.audience)
                        && paint::matches(&n.title, &n.path, &query)
                })
                .take(5)
            {
                found = true;
                let id = n.id.clone();
                let local = id.clone();
                matches =
                    matches.child(
                        row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(ACCENT))
                                    .id(format!("open-{id}"))
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .child(n.title.clone())
                                    .on_click(cx.listener(move |ws, _, w, cx| {
                                        ws.open_note(id.clone(), w, cx)
                                    })),
                            )
                            .child(
                                action(format!("focus-{local}"), "Local", cx, move |ws, w, cx| {
                                    let g = &mut ws.knowledge.graph;
                                    g.search.update(cx, |s, cx| s.set_value("", w, cx));
                                    g.focus(local.clone(), cx);
                                })
                                .xsmall()
                                .tooltip(n.path.clone()),
                            ),
                    );
            }
            panel = panel.child(if found {
                matches
            } else {
                hint("No matching pages.")
            });
        }
        panel = panel.child(row().children([Scope::Global, Scope::Local].map(|scope| {
            choice(
                if scope == Scope::Global {
                    "Global"
                } else {
                    "Local"
                },
                scope == f.scope,
                cx,
                move |ws, w, cx| {
                    ws.change_graph_filter(w, cx, |f| f.scope = scope);
                },
            )
            .flex_1()
        })));
        if f.scope == Scope::Local {
            let count = f.hops.0;
            let focus = self.focus_title().filter(|_| {
                self.snapshot
                    .nodes
                    .iter()
                    .any(|n| Some(&n.id) == f.focus_page_id.as_ref())
            });
            panel =
                panel
                    .child(
                        hint(
                            focus
                                .unwrap_or("Click a node to focus the local graph.")
                                .to_owned(),
                        )
                        .truncate(),
                    )
                    .child(row().child(hint("Depth")).child(div().flex_1()).children(
                        [1, 2, 3].map(|n| {
                            let b = action(
                                format!("depth-{n}"),
                                format!("{n} {}", if n == 1 { "hop" } else { "hops" }),
                                cx,
                                move |ws, w, cx| {
                                    ws.change_graph_filter(w, cx, |f| f.hops = DomainInt(n))
                                },
                            )
                            .xsmall();
                            if n == count {
                                b.text_color(rgb(ACCENT))
                            } else {
                                b.ghost()
                            }
                        }),
                    ));
        }
        panel = panel
            .child(
                stack().gap_1().child(hint("Audience")).child(
                    row().flex_wrap().children(
                        [
                            ("All", None),
                            ("Private", Some(Audience::Private)),
                            ("Shared", Some(Audience::Shared)),
                            ("Agent", Some(Audience::Agent)),
                        ]
                        .map(|(label, aud)| {
                            choice(label, f.audience == aud, cx, move |ws, w, cx| {
                                ws.change_graph_filter(w, cx, |f| {
                                    if aud == Some(Audience::Agent) {
                                        f.include_agent = true;
                                    }
                                    f.audience = aud.clone();
                                })
                            })
                            .xsmall()
                        }),
                    ),
                ),
            )
            .child(toggle("Orphans", f.show_orphans, cx, |f| {
                f.show_orphans = !f.show_orphans
            }))
            .child(toggle("Unresolved links", f.show_unresolved, cx, |f| {
                f.show_unresolved = !f.show_unresolved
            }))
            .child(toggle("Agent knowledge", f.include_agent, cx, |f| {
                f.include_agent = !f.include_agent;
                if !f.include_agent && f.audience == Some(Audience::Agent) {
                    f.audience = None;
                }
            }));
        if !self.snapshot.groups.is_empty() {
            let mut groups = stack()
                .gap_1()
                .border_t_1()
                .border_color(rgb(BORDER))
                .pt_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Groups"));
            for group in &self.snapshot.groups {
                groups = groups.child(
                    row()
                        .child(
                            div()
                                .flex_none()
                                .size(px(8.))
                                .rounded_full()
                                .bg(rgb(paint::color(&group.color_hex))),
                        )
                        .child(hint(format!("path:{}", group.name)).flex_1().truncate())
                        .child(hint(group.count.to_string()).text_color(rgb(DIM))),
                );
            }
            panel = panel.child(groups);
        }
        let modifier = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl"
        };
        let guide = format!(
            "Drag a node to move it. Drag the canvas or scroll to pan. \
            Pinch or {modifier}+scroll to zoom. Click to open a page, or right-click for its local graph."
        );
        panel = panel.child(hint(guide).text_color(rgb(DIM)));
        div()
            .w(px(260.))
            .max_w(relative(0.5))
            .h_full()
            .pb_3()
            .pr_3()
            .child(
                div()
                    .id("graph-filters")
                    .size_full()
                    .overflow_y_scroll()
                    .child(panel),
            )
    }
}
