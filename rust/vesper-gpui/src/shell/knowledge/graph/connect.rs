use super::*;
use crate::shell::style as hig;

const TASKS: &str = "/api/v1/scheduled-tasks";
const LIBRARIAN: &str = "Weekly Knowledge librarian";
const PROMPT: &str = "Call librarian_pass with all: true. Propose links for unlinked mentions \
    and report orphans and unresolved links. Send every change as a suggestion for my review. \
    Then summarise what you found in a few lines.";
const PAGE: usize = 100;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Unresolved,
    Orphans,
    Related,
}

#[derive(Default)]
pub(super) struct Connections {
    tab: Tab,
    selected: Option<String>,
    missing: Vec<KnUnresolvedTarget>,
    shown: usize,
    orphans: Vec<Page>,
    more: bool,
    loading: bool,
    error: Option<&'static str>,
    related: Option<Result<Vec<Page>, &'static str>>,
    loading_related: bool,
}

#[derive(Default)]
pub(super) struct Librarian {
    task: Option<Result<Option<TaskInfo>, &'static str>>,
    busy: bool,
    status: Option<Result<&'static str, &'static str>>,
}

#[derive(serde::Deserialize)]
struct TaskInfo {
    id: String,
    at_time: String,
    enabled: bool,
}

fn task_info(v: Value) -> Result<TaskInfo, &'static str> {
    serde_json::from_value::<TaskInfo>(v)
        .ok()
        .filter(|t| valid(&t.id))
        .ok_or("Invalid librarian task.")
}

fn task_body(timezone: &str) -> Value {
    json!({"at_time":"09:00","enabled":true,"frequency":"weekly","instructions":PROMPT,
        "kind":"prompt","name":LIBRARIAN,"timezone":timezone,"weekdays":[1]})
}

#[derive(serde::Deserialize)]
struct Page {
    id: String,
    title: String,
    #[serde(default, alias = "subtitle")]
    path: String,
    #[serde(default)]
    snippet: String,
}

fn pages(v: &Value, related: bool) -> Result<Vec<Page>, &'static str> {
    v[if related { "results" } else { "rows" }]
        .as_array()
        .ok_or("Missing page list.")?
        .iter()
        .filter(|p| !related || p["kind"] == "page")
        .map(|p| {
            serde_json::from_value::<Page>(p.clone())
                .ok()
                .filter(|p| valid(&p.id))
                .ok_or("Invalid page in results.")
        })
        .collect()
}

impl Graph {
    pub(super) fn update_targets(&mut self) {
        if let (Some(c), Some(Ok(net))) = (&mut self.connections, &self.network) {
            c.missing = kn_shell_unresolved_targets(net.as_ref().clone());
            if let Some(name) = &c.selected {
                c.missing.sort_by_key(|t| t.name != *name);
            }
        }
    }
}

impl Workspace {
    pub(in crate::shell::knowledge) fn show_connections(
        &mut self,
        selected: Option<String>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let g = &mut self.knowledge.graph;
        g.clear_motion();
        g.connection_id += 1;
        let ticket = g.connection_id;
        let tab = if selected.is_some() {
            Tab::Unresolved
        } else {
            g.connections.as_ref().map(|c| c.tab).unwrap_or_default()
        };
        g.connections = Some(Connections {
            selected,
            shown: PAGE,
            tab,
            ..Default::default()
        });
        g.update_targets();
        if !g.librarian.busy {
            g.librarian.task = None;
            g.librarian.status = None;
            self.note_request(
                Method::GET,
                TASKS.into(),
                None,
                w,
                cx,
                move |ws, result, _, _| {
                    let g = &mut ws.knowledge.graph;
                    if g.connection_id != ticket || g.librarian.busy {
                        return;
                    }
                    g.librarian.task = Some(result.and_then(|v| {
                        v["tasks"]
                            .as_array()
                            .ok_or("Missing scheduled tasks.")?
                            .iter()
                            .find(|t| t["name"] == LIBRARIAN && t["kind"] == "prompt")
                            .cloned()
                            .map(task_info)
                            .transpose()
                    }));
                },
            );
        }
        self.load_graph_orphans(w, cx);
        if tab == Tab::Related {
            self.load_graph_related(w, cx);
        }
        cx.notify();
    }

    // The semantic endpoint can start an indexing pass. Wait until its tab is opened.
    fn load_graph_related(&mut self, w: &mut Window, cx: &mut Cx) {
        let g = &mut self.knowledge.graph;
        let ticket = g.connection_id;
        let Some(c) = &mut g.connections else { return };
        if c.loading_related {
            return;
        }
        if let Some(id) = g.filter.focus_page_id.clone().filter(|id| valid(id)) {
            c.loading_related = true;
            c.related = None;
            self.note_request(
                Method::GET,
                format!("/api/v1/search/related?kind=page&id={id}&limit=30"),
                None,
                w,
                cx,
                move |ws, result, _, _| {
                    let g = &mut ws.knowledge.graph;
                    if g.connection_id == ticket
                        && let Some(c) = &mut g.connections
                    {
                        c.loading_related = false;
                        c.related = Some(result.and_then(|v| pages(&v, true)));
                    }
                },
            );
        }
        cx.notify();
    }

    fn load_graph_orphans(&mut self, w: &mut Window, cx: &mut Cx) {
        let g = &mut self.knowledge.graph;
        let Some(c) = &mut g.connections else { return };
        if c.loading {
            return;
        }
        c.loading = true;
        c.error = None;
        let ticket = g.connection_id;
        let offset = c.orphans.len();
        let agent = g.filter.include_agent;
        let path = format!(
            "/api/v1/knowledge/pages?orphans=true&limit={PAGE}&offset={offset}&include_agent={agent}"
        );
        self.note_request(Method::GET, path, None, w, cx, move |ws, result, _, _| {
            let g = &mut ws.knowledge.graph;
            if g.connection_id != ticket {
                return;
            }
            let Some(c) = &mut g.connections else { return };
            c.loading = false;
            match result.and_then(|v| Ok((pages(&v, false)?, v["has_more"] == true))) {
                Ok((rows, more)) => {
                    c.more = more && !rows.is_empty();
                    c.orphans.extend(rows);
                }
                Err(e) => c.error = Some(e),
            }
        });
    }

    fn run_graph_librarian(&mut self, w: &mut Window, cx: &mut Cx) {
        let l = &mut self.knowledge.graph.librarian;
        if l.busy {
            return;
        }
        let Some(Ok(task)) = &l.task else { return };
        let (path, body, success) = if let Some(t) = task {
            (format!("{TASKS}/{}/run", t.id), None, "Librarian started.")
        } else {
            let zone = jiff::tz::TimeZone::system();
            (
                TASKS.to_owned(),
                Some(task_body(zone.iana_name().unwrap_or("UTC"))),
                "Weekly librarian scheduled.",
            )
        };
        l.busy = true;
        l.status = None;
        self.note_request(Method::POST, path, body, w, cx, move |ws, result, _, _| {
            let l = &mut ws.knowledge.graph.librarian;
            l.busy = false;
            match result.and_then(task_info) {
                Ok(task) => {
                    l.task = Some(Ok(Some(task)));
                    l.status = Some(Ok(success));
                }
                Err(e) => {
                    l.status = Some(Err(e));
                    l.task = Some(Err("Refresh to check the current schedule."));
                }
            }
        });
    }
}

impl Librarian {
    fn card(&self, cx: &Cx) -> Div {
        let task = self
            .task
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(Option::as_ref);
        let title = match task {
            None => "Weekly librarian pass".into(),
            Some(t) if !t.enabled => "Weekly librarian pass · Paused".into(),
            Some(t) => format!("Weekly librarian pass · Mondays {}", t.at_time),
        };
        let help = "A persona proposes links for unlinked mentions and lists orphans. \
            You review suggestions before anything changes.";
        let mut info = stack()
            .flex_1()
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(hint(help));
        if let Some(result) = self.status {
            info = info.child(match result {
                Ok(msg) => hint(msg).text_color(rgb(hig::GREEN)),
                Err(e) => hint(e).text_color(rgb(RED)),
            });
        }
        let mut line = card().flex_row().items_center().gap_3().child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(36.))
                .rounded_full()
                .bg(rgb(hig::SELECTED))
                .child(
                    Icon::new(Glyph::Lightbulb)
                        .size(px(18.))
                        .text_color(rgb(ACCENT)),
                ),
        );
        if let Some(Err(e)) = self.task.as_ref() {
            info = info.child(hint(*e).text_color(rgb(RED)));
            line = line
                .child(info)
                .child(action("tasks-retry", "Retry", cx, |ws, w, cx| {
                    ws.show_connections(None, w, cx)
                }));
        } else {
            let label = if self.busy {
                "Starting…"
            } else if self.task.is_none() {
                "Checking…"
            } else if task.is_some() {
                "Run now"
            } else {
                "Set it up"
            };
            let button = action("librarian", label, cx, Workspace::run_graph_librarian)
                .disabled(self.busy || self.task.is_none());
            line = line.child(info).child(if task.is_some() {
                button
            } else {
                button
                    .primary()
                    .tooltip("Schedule for Mondays at 09:00 local time")
            });
        }
        line
    }
}

impl Connections {
    pub(super) fn footer(&self) -> Div {
        footer(
            "Private pages are only checked against your own pages",
            format!(
                "{} unresolved · {}{} orphans",
                self.missing.len(),
                self.orphans.len(),
                if self.more { "+" } else { "" }
            ),
        )
    }

    pub(super) fn view(&self, ws: &Workspace, cx: &Cx) -> Div {
        let g = &ws.knowledge.graph;
        let tabs = row().flex_wrap().children(
            [
                (
                    Tab::Unresolved,
                    format!("Unresolved links ({})", self.missing.len()),
                ),
                (
                    Tab::Orphans,
                    format!(
                        "Orphans ({}{})",
                        self.orphans.len(),
                        if self.more { "+" } else { "" }
                    ),
                ),
                (Tab::Related, "Related pages".to_owned()),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (tab, text))| {
                let b = action(format!("connect-tab-{i}"), text, cx, move |ws, w, cx| {
                    if let Some(c) = &mut ws.knowledge.graph.connections
                        && c.tab != tab
                    {
                        c.tab = tab;
                        if tab == Tab::Related && c.related.is_none() {
                            ws.load_graph_related(w, cx);
                        }
                    }
                });
                if tab == self.tab {
                    b.text_color(rgb(ACCENT))
                } else {
                    b.ghost()
                }
            }),
        );
        let mut body = stack()
            .gap_4()
            .max_w(px(880.))
            .w_full()
            .p(px(28.))
            .child(
                row()
                    .gap_2()
                    .child(Icon::new(Glyph::Link).size(px(18.)).text_color(rgb(ACCENT)))
                    .child(
                        div()
                            .text_size(px(21.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Keep notes connected"),
                    ),
            )
            .child(g.librarian.card(cx))
            .child(tabs);
        match self.tab {
            Tab::Unresolved => {
                body = body.child(hint(
                    "Links to pages that don’t exist yet. Create one to resolve links to it.",
                ));
                body = body.child(match &g.network {
                    None => hint("Loading links…"),
                    Some(Err(e)) => row().child(hint(*e).text_color(rgb(RED))).child(action(
                        "retry-links",
                        "Retry",
                        cx,
                        Workspace::load_graph_network,
                    )),
                    Some(Ok(_)) if self.missing.is_empty() => hint("Every link resolves."),
                    _ => self.targets(cx),
                });
            }
            Tab::Orphans => {
                let help = "Pages with no links in or out. Open one to add links, or let the librarian suggest them.";
                body = body.child(hint(help)).child(page_list(&self.orphans, cx));
                if self.loading {
                    body = body.child(hint("Loading pages…"));
                } else if let Some(e) = self.error {
                    body = body.child(row().child(hint(e).text_color(rgb(RED))).child(action(
                        "retry-orphans",
                        "Retry",
                        cx,
                        Workspace::load_graph_orphans,
                    )));
                } else if self.more {
                    body = body.child(action(
                        "more-orphans",
                        "Load more",
                        cx,
                        Workspace::load_graph_orphans,
                    ));
                } else if self.orphans.is_empty() {
                    body = body.child(hint("Every page links somewhere."));
                }
            }
            Tab::Related => {
                if let Some(title) = g.focus_title() {
                    body = body.child(hint(format!("Pages related to {title}")));
                }
                body = body.child(match &self.related {
                    _ if g.filter.focus_page_id.is_none() => {
                        hint("Open a page or right-click a graph node to choose a page first.")
                    }
                    None => hint("Finding related pages…"),
                    Some(Err(e)) => row().child(hint(*e).text_color(rgb(RED))).child(action(
                        "retry-related",
                        "Retry",
                        cx,
                        Workspace::load_graph_related,
                    )),
                    Some(Ok(items)) if items.is_empty() => hint("No related pages found yet."),
                    Some(Ok(items)) => page_list(items, cx),
                });
            }
        }
        div().flex_1().min_h_0().child(
            div()
                .id(("graph-connections", self.tab as usize))
                .size_full()
                .overflow_y_scroll()
                .child(div().flex().justify_center().child(body)),
        )
    }

    fn targets(&self, cx: &Cx) -> Div {
        let mut list = stack();
        for (i, t) in self.missing.iter().take(self.shown).enumerate() {
            let mut sources = row().flex_wrap().child(hint("From"));
            for source in t.sources.iter().take(3) {
                let id = source.id.clone();
                sources = sources.child(
                    hint(source.title.clone())
                        .truncate()
                        .id(format!("source-{i}-{id}"))
                        .cursor_pointer()
                        .hover(|s| s.underline().text_color(rgb(ACCENT)))
                        .on_click(cx.listener(move |ws, _, w, cx| ws.open_note(id.clone(), w, cx))),
                );
            }
            if t.sources.len() > 3 {
                sources = sources.child(hint(format!("and {} more", t.sources.len() - 3)));
            }
            let name = t.name.clone();
            let count = t.sources.len();
            list = list.child(
                card()
                    .flex_row()
                    .items_center()
                    .when(self.selected.as_ref() == Some(&name), |v| {
                        v.border_color(rgb(ACCENT))
                    })
                    .child(
                        stack()
                            .gap_1()
                            .flex_1()
                            .child(div().text_color(rgb(ACCENT)).truncate().child(name.clone()))
                            .when(count > 0, |v| v.child(sources)),
                    )
                    .child(hint(format!(
                        "{count} {}",
                        if count == 1 { "page" } else { "pages" }
                    )))
                    .child(action(
                        format!("create-target-{i}"),
                        "Create page",
                        cx,
                        move |ws, w, cx| {
                            ws.new_note(kn::name_of(&name), kn::parent_of(&name), w, cx);
                        },
                    )),
            );
        }
        if self.shown < self.missing.len() {
            list = list.child(action("more-targets", "Show more", cx, |ws, _, _| {
                if let Some(c) = &mut ws.knowledge.graph.connections {
                    c.shown += PAGE;
                }
            }));
        }
        list
    }
}

fn page_list(items: &[Page], cx: &Cx) -> Div {
    stack().gap_0().children(items.iter().map(|item| {
        let id = item.id.clone();
        row()
            .id(format!("connection-{id}"))
            .gap_2()
            .border_b_1()
            .border_color(rgb(BORDER))
            .p_2()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(SURFACE)))
            .child(
                Icon::new(Glyph::FileText)
                    .size(px(14.))
                    .text_color(rgb(DIM)),
            )
            .child(
                stack()
                    .flex_1()
                    .gap_1()
                    .child(div().truncate().child(item.title.clone()))
                    .when(!item.snippet.is_empty(), |s| {
                        s.child(hint(item.snippet.clone()).line_clamp(2))
                    }),
            )
            .child(hint(kn::folder_display(&item.path)).truncate())
            .on_click(cx.listener(move |ws, _, w, cx| ws.open_note(id.clone(), w, cx)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_related_pages_are_opened_as_notes() {
        let result = json!({"results":[
            {"kind":"chat","id":"ch"},
            {"kind":"page","id":"p","title":"Note","subtitle":"Docs/Note"}
        ]});
        let rows = pages(&result, true).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, "Docs/Note");
        assert!(pages(&json!({"rows":[{"id":"../bad","title":"Invalid"}]}), false).is_err());
    }

    #[test]
    fn scheduled_pass_uses_local_monday_and_returned_task_id() {
        let b = task_body("America/Los_Angeles");
        assert_eq!(b["weekdays"], json!([1]));
        assert_eq!(b["at_time"], "09:00");
        assert_eq!(b["timezone"], "America/Los_Angeles");
        assert!(task_info(json!({"id":"task-1","at_time":"09:00","enabled":true})).is_ok());
        assert!(task_info(json!({"id":"a/run","at_time":"09:00","enabled":true})).is_err());
    }
}
