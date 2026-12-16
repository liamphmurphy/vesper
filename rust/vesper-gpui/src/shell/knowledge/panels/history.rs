use super::*;
use crate::live::media::Preview;
use logic::{KlDiffLine, KlDiffLineKind};

#[derive(Default)]
pub(super) struct History {
    comparing: Option<String>,
    comparison: Option<Result<Comparison, &'static str>>,
    restore: Option<String>,
}

struct Comparison {
    limited: bool,
    lines: Vec<KlDiffLine>,
}

fn content_path(page: &str, version: &str) -> Option<String> {
    (valid(page) && valid(version))
        .then(|| format!("/api/v1/artifacts/{page}/versions/{version}/content"))
}

fn compare(old: &str, current: &str, suggestion: bool) -> Comparison {
    // live::media decodes at most 5,000 characters. Never show the unseen
    // remainder of the published version as newly inserted text.
    let limited = old.chars().count() >= 5000 || current.chars().nth(5000).is_some();
    let after = if limited {
        current.chars().take(5000).collect()
    } else {
        current.to_owned()
    };
    Comparison {
        limited,
        lines: if old == after {
            vec![]
        } else if suggestion {
            logic::diff_lines(&after, old)
        } else {
            logic::diff_lines(old, &after)
        },
    }
}

pub(super) fn diff(lines: &[KlDiffLine]) -> Div {
    use KlDiffLineKind::*;
    let mut view = stack()
        .gap(px(2.))
        .font_family(if cfg!(target_os = "macos") {
            "Menlo"
        } else {
            "monospace"
        });
    for line in lines {
        let (prefix, fg, bg) = match line.kind {
            Removed => ("−", RED, crate::shell::style::NEGATIVE),
            Added => ("+", GREEN, crate::shell::style::POSITIVE),
            Unchanged => (" ", MUTED, 0),
        };
        let mut offset = 0;
        let spans = line.segments.iter().filter_map(|seg| {
            let start = offset;
            offset += seg.text.len();
            (seg.is_changed && start != offset).then_some((
                start..offset,
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    strikethrough: (line.kind == Removed).then_some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..Default::default()
                },
            ))
        });
        view = view.child(
            row()
                .items_start()
                .rounded_sm()
                .px_1()
                .py(px(2.))
                .when(bg != 0, |v| v.bg(rgb(bg)))
                .text_color(rgb(fg))
                .child(prefix)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(StyledText::new(line.text.clone()).with_highlights(spans)),
                ),
        );
    }
    view
}

impl Workspace {
    pub(super) fn compare_note_version(
        &mut self,
        version: String,
        suggestion: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(path) = self
            .inspected_id()
            .and_then(|id| content_path(id, &version))
        else {
            return;
        };
        let stamp = self.panel_stamp();
        let h = &mut self.knowledge.panels.history;
        if h.comparing.as_ref() == Some(&version) {
            *h = History::default();
            return;
        }
        *h = History {
            comparing: Some(version.clone()),
            ..Default::default()
        };
        let Some(client) = &self.client else {
            h.comparison = Some(Err("Sign in to compare versions"));
            return;
        };
        let rx = client.preview(path);
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await.unwrap_or(Err("Session closed"));
            let _ = this.update_in(cx, |ws, _, cx| {
                if stamp != ws.panel_stamp() {
                    return;
                }
                let k = &mut ws.knowledge;
                let h = &mut k.panels.history;
                if h.comparing.as_ref() != Some(&version) {
                    return;
                }
                h.comparison = Some(match result {
                    Ok(Preview::Text(old)) => {
                        Ok(compare(&old, field(&k.page, "body_md"), suggestion))
                    }
                    Ok(_) => Err("This version has no Markdown preview."),
                    Err(e) => Err(e),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn version_comparison(&self, version: &str, suggestion: bool, cx: &mut Cx) -> Div {
        let h = &self.knowledge.panels.history;
        let open = h.comparing.as_deref() == Some(version);
        let id = version.to_owned();
        let mut view = stack().child(
            button(
                format!("compare-{id}"),
                if open { "Hide comparison" } else { "Compare" },
                cx,
                move |ws, w, cx| ws.compare_note_version(id.clone(), suggestion, w, cx),
            )
            .xsmall(),
        );
        if !open {
            return view;
        }
        match &h.comparison {
            None => view.child(caption("Loading version…")),
            Some(Err(e)) => view.child(caption(*e).text_color(rgb(RED))),
            Some(Ok(c)) => {
                view = view.child(caption(if suggestion {
                    "Markdown · saved page → suggestion"
                } else {
                    "Markdown · selected version → current saved page"
                }));
                if c.limited {
                    view = view.child(caption("Preview limited to the first 5,000 characters."));
                }
                if c.lines.is_empty() {
                    view.child(caption("No Markdown changes in this comparison."))
                } else {
                    view.child(diff(&c.lines))
                }
            }
        }
    }

    pub(super) fn panel_history(&self, cx: &mut Cx) -> Div {
        let page = &self.knowledge.page;
        let versions = list(page, "versions");
        let mut view = stack().child(section("Version history", versions.len()));
        if versions.is_empty() {
            return view.child(caption("No saved versions yet."));
        }
        for v in versions {
            let id = field(v, "id").to_owned();
            let current = page["version_id"] == id;
            let title = if field(v, "label").is_empty() {
                format!("v{}", v["seq"])
            } else {
                field(v, "label").to_owned()
            };
            let mut item = card().gap_1().child(
                row()
                    .child(label(title).flex_1().truncate())
                    .when(current, |d| {
                        d.child(caption("Current").text_color(rgb(GREEN)))
                    })
                    .child(caption(when_written(field(v, "created_at")))),
            );
            if !field(v, "note").is_empty() {
                item = item.child(
                    div()
                        .text_color(rgb(MUTED))
                        .line_clamp(3)
                        .child(field(v, "note").to_owned()),
                );
            }
            let mut actions =
                row()
                    .justify_between()
                    .child(caption(if v["author_type"] == "agent" {
                        "Persona edit"
                    } else {
                        "You"
                    }));
            if !current && valid(&id) {
                let confirming = self.knowledge.panels.history.restore.as_ref() == Some(&id);
                let selected = id.clone();
                actions = actions.child(
                    button(
                        format!("restore-{id}"),
                        if confirming { "Cancel" } else { "Restore" },
                        cx,
                        move |ws, _, _| {
                            ws.knowledge.panels.history.restore =
                                (!confirming).then(|| selected.clone());
                        },
                    )
                    .xsmall()
                    .disabled(self.panel_locked()),
                );
                item = item.child(actions);
                if confirming {
                    let selected_id = id.clone();
                    let confirm = button(
                        format!("confirm-{id}"),
                        "Restore version",
                        cx,
                        move |ws, w, cx| {
                            let Some(page) = ws.inspected_id() else {
                                return;
                            };
                            let path =
                                format!("/api/v1/knowledge/pages/{page}/restore/{selected_id}");
                            let write = Write {
                                method: Method::POST,
                                path,
                                body: None,
                            };
                            ws.write_panel(vec![write], w, cx);
                        },
                    )
                    .primary()
                    .disabled(self.panel_locked());
                    item = item
                        .child(caption(
                            "Restore the full text and properties as a new version?",
                        ))
                        .child(confirm);
                }
                item = item.child(self.version_comparison(&id, false, cx));
            } else {
                item = item.child(actions);
            }
            view = view.child(item);
        }
        view
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(in crate::shell::knowledge) fn check_versions(&mut self, w: &mut Window, cx: &mut Cx) {
        let k = &mut self.knowledge;
        let version = list(&k.page, "versions")
            .iter()
            .find(|v| v["seq"] == 2)
            .expect("autosaved version");
        let id = field(version, "id").to_owned();
        assert!(valid(&id));
        k.panels.tab = Tab::History;
        self.compare_note_version(id, false, w, cx);
        cx.notify();
    }
    pub(in crate::shell::knowledge) fn checked_comparison(&self) -> bool {
        let h = &self.knowledge.panels.history;
        let Some(diff) = &h.comparison else {
            return false;
        };
        assert!(!diff.as_ref().expect("Markdown diff").lines.is_empty());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_never_marks_the_unseen_suffix_as_inserted() {
        let old = "🪴".repeat(5000);
        let result = compare(&old, &format!("{old}more"), false);
        assert!(result.limited && result.lines.is_empty());
        let full = compare("old", "new", false);
        assert!(!full.limited);
        assert_eq!(full.lines[0].kind, KlDiffLineKind::Removed);
        assert_eq!(full.lines[1].kind, KlDiffLineKind::Added);
        let proposal = compare("new", "old", true);
        assert_eq!(proposal.lines, full.lines);
    }
    #[test]
    fn comparison_uses_only_the_bound_artifact_content_route() {
        assert_eq!(
            content_path("page", "v-1").as_deref(),
            Some("/api/v1/artifacts/page/versions/v-1/content")
        );
        assert!(content_path("page", "../other").is_none());
        assert!(content_path("a?b", "version").is_none());
    }
}
