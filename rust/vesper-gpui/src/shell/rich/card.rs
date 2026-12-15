use super::*;
use vesper_client_rich_blocks::graphs;

pub(super) struct Card {
    kind: String,
    source: String,
    content: Result<Content, RbError>,
}

enum Content {
    Recommend(cards::RbRecommendCard),
    Choices(cards::RbChoicesCard),
    Ask(interactive::ask::RbAsk),
    Quiz(interactive::quiz::RbQuiz),
    Tabs(data::RbTabsSpec),
    Code(data::RbCodeGroupSpec),
    Details(data::RbDetailsSpec),
    Chart(Box<charts::RbChartSpec>),
    Stats(charts::RbStatsSpec),
    Gauge(planning::RbGauge),
    Palette(planning::RbPalette),
    Diff(comparisons::RbDiffSpec),
    Table(displays::Table),
    Tree(displays::Tree),
    Markdown(String),
    Links(Option<String>, Vec<(String, Option<String>)>),
}

pub(super) fn parse(language: &str, meta: Option<&str>, source: &str) -> Option<Card> {
    use Content::*;
    let kind = streaming::rb_streaming_canonical_kind(language.to_owned());
    let info = meta.map(|m| format!("{language} {m}"));
    let raw = || source.to_owned();
    let invalid = || RbError::invalid(format!("Invalid {kind} block"));
    let content = match kind.as_str() {
        "choices" => cards::parse_rb_choices(raw())
            .map(Choices)
            .ok_or_else(invalid),
        "ask" => interactive::ask::parse_rb_ask(raw()).map(Ask),
        "quiz" => interactive::quiz::parse_rb_quiz(raw()).map(Quiz),
        "tabs" => data::parse_rb_tabs(raw()).map(Tabs),
        "code-group" => data::parse_rb_code_group(raw()).map(Code),
        "details" => data::parse_rb_details(raw(), info).map(Details),
        "chart" => charts::parse_rb_chart(raw()).map(|v| Chart(Box::new(v))),
        "stats" => charts::parse_rb_stats(raw()).map(Stats),
        "gauge" => planning::parse_rb_gauge(raw()).map(Gauge),
        "palette" => planning::parse_rb_palette(raw()).map(Palette),
        "diff" => comparisons::parse_rb_diff(raw(), info).map(Diff),
        "datatable" => data::parse_rb_data_table(raw()).map(|v| Table(displays::datatable(v))),
        "kv" => data::parse_rb_kv(raw()).map(|v| {
            Table(displays::Table::new(
                v.title,
                v.subtitle,
                &["Key", "Value"],
                v.items
                    .into_iter()
                    .map(|i| {
                        vec![
                            match i.section {
                                Some(s) => format!("{s} · {}", i.key),
                                None => i.key,
                            },
                            i.value,
                        ]
                    })
                    .collect(),
            ))
        }),
        "json-tree" => {
            data::parse_rb_json_tree(raw(), info).map(|v| Tree(displays::json(v.title, v.tree)))
        }
        "tree" => comparisons::parse_rb_tree(raw(), info).map(|v| Tree(displays::files(v))),
        "compare" => comparisons::parse_rb_compare(raw()).map(|v| Table(displays::compare(v))),
        "timeline" => comparisons::parse_rb_timeline(raw()).map(|v| {
            Table(displays::Table::new(
                v.title,
                v.subtitle,
                &["Lane", "Event", "Start", "End", "Note"],
                v.items
                    .into_iter()
                    .map(|i| {
                        vec![
                            i.lane,
                            i.label,
                            format!("{} {}", i.start, v.unit),
                            i.end.map(|n| format!("{n} {}", v.unit)).unwrap_or_default(),
                            i.annotation.unwrap_or_default(),
                        ]
                    })
                    .collect(),
            ))
        }),
        "map" => charts::parse_rb_map(raw()).map(|v| {
            Table(displays::Table::new(
                v.title,
                v.subtitle,
                &["Place", "Coordinates", "Detail"],
                v.pins
                    .into_iter()
                    .map(|p| {
                        vec![
                            p.label,
                            format!("{}, {}", p.lat, p.lon),
                            p.detail.unwrap_or_default(),
                        ]
                    })
                    .chain(v.routes.into_iter().map(|r| {
                        vec![
                            r.label,
                            format!("{} points", r.points.len()),
                            "Route".into(),
                        ]
                    }))
                    .collect(),
            ))
        }),
        "graph" => graphs::parse_rb_graph(raw()).map(|v| {
            let name = |id: &String| {
                v.nodes
                    .iter()
                    .find(|n| n.id == *id)
                    .map(|n| n.label.clone())
                    .unwrap_or_else(|| id.clone())
            };
            let rows = v
                .edges
                .iter()
                .map(|e| {
                    vec![
                        name(&e.from),
                        e.label
                            .clone()
                            .unwrap_or_else(|| if e.directed { "→" } else { "↔" }.into()),
                        name(&e.to),
                    ]
                })
                .collect();
            Table(displays::Table::new(
                v.title,
                v.subtitle,
                &["From", "Relationship", "To"],
                rows,
            ))
        }),
        "plot" => graphs::parse_rb_plot(raw()).map(|v| {
            Table(displays::Table::new(
                v.title,
                v.subtitle,
                &["Function", "Expression", "Error"],
                v.functions
                    .into_iter()
                    .map(|f| vec![f.label, f.expr, f.error.unwrap_or_default()])
                    .collect(),
            ))
        }),
        "week" => interactive::week::parse_rb_week(raw()).map(|v| {
            Table(displays::Table::new(
                v.title,
                v.time_zone,
                &["Type", "Event", "Start", "End", "Note"],
                v.events
                    .into_iter()
                    .map(|e| ("Event", e))
                    .chain(v.suggestions.into_iter().map(|e| ("Suggestion", e)))
                    .map(|(kind, e)| {
                        vec![
                            kind.into(),
                            e.title,
                            e.start,
                            e.end.unwrap_or_default(),
                            e.note.unwrap_or_default(),
                        ]
                    })
                    .collect(),
            ))
        }),
        "research-plan" => cards::parse_rb_research_plan(raw())
            .map(|v| {
                Table(displays::Table::new(
                    Some(v.title),
                    None,
                    &["Topic", "Question"],
                    v.questions
                        .into_iter()
                        .map(|q| vec![q.label, q.question])
                        .collect(),
                ))
            })
            .ok_or_else(invalid),
        "recommend" => cards::parse_rb_recommend(raw())
            .map(Recommend)
            .ok_or_else(invalid),
        "product" => cards::parse_rb_product(raw())
            .map(|v| {
                Links(
                    v.title,
                    v.items
                        .into_iter()
                        .map(|i| {
                            (
                                [Some(i.name), i.price, i.rating, i.badge, i.description]
                                    .into_iter()
                                    .flatten()
                                    .collect::<Vec<_>>()
                                    .join(" · "),
                                i.url,
                            )
                        })
                        .collect(),
                )
            })
            .ok_or_else(invalid),
        "gallery" => cards::parse_rb_gallery(raw())
            .map(|v| {
                Links(
                    v.title,
                    v.items
                        .into_iter()
                        .map(|i| {
                            (
                                i.caption.or(i.source).unwrap_or_default(),
                                i.url.or(i.image),
                            )
                        })
                        .collect(),
                )
            })
            .ok_or_else(invalid),
        "compare-images" => comparisons::parse_rb_compare_images(raw()).map(|v| {
            Links(
                v.title,
                vec![
                    (v.before_label, Some(v.before.raw)),
                    (v.after_label, Some(v.after.raw)),
                ],
            )
        }),
        "http" => data::parse_rb_http(raw()).map(|v| {
            let title = Some(format!(
                "{} {} {}",
                v.method,
                v.url,
                v.status.map(|s| s.to_string()).unwrap_or_default()
            ));
            if let Some(tree) = v.json_body {
                Tree(displays::json(title, tree))
            } else {
                let mut rows: Vec<_> = v
                    .headers
                    .into_iter()
                    .map(|h| vec![h.name, h.value])
                    .collect();
                if let Some(body) = v.text_body {
                    rows.push(vec!["Body".into(), body]);
                }
                Table(displays::Table::new(
                    title,
                    v.title,
                    &["Field", "Value"],
                    rows,
                ))
            }
        }),
        // Keep the shared, human-readable summaries for specialist cards. Never execute
        // commands, workflows, embedded applications, or load media from the transcript.
        "run" => engineering::parse_rb_run(raw()).map(|v| Markdown(v.markdown_fallback())),
        "logs" => engineering::parse_rb_logs(raw()).map(|v| Markdown(v.markdown_fallback())),
        "changeset" => {
            engineering::parse_rb_changeset(raw()).map(|v| Markdown(v.markdown_fallback()))
        }
        "stacktrace" => {
            engineering::parse_rb_stacktrace(raw()).map(|v| Markdown(v.markdown_fallback()))
        }
        "flame" => engineering::parse_rb_flame(raw()).map(|v| Markdown(v.markdown_fallback())),
        "code-tour" => {
            engineering::parse_rb_code_tour(raw()).map(|v| Markdown(v.markdown_fallback()))
        }
        "cron" => engineering::parse_rb_cron(raw()).map(|v| Markdown(v.markdown_fallback())),
        "decision" => planning::parse_rb_decision(raw()).map(|v| Markdown(v.markdown_fallback())),
        "positions" => planning::parse_rb_positions(raw()).map(|v| Markdown(v.markdown_fallback())),
        "estimate" => planning::parse_rb_estimate(raw()).map(|v| Markdown(v.markdown_fallback())),
        "annotate" => planning::parse_rb_annotate(raw()).map(|v| Markdown(v.markdown_fallback())),
        "recipe" => {
            interactive::recipe::parse_rb_recipe(raw()).map(|v| Markdown(v.markdown_fallback()))
        }
        "itinerary" => interactive::itinerary::parse_rb_itinerary(raw())
            .map(|v| Markdown(v.markdown_fallback())),
        "workout" => {
            interactive::workout::parse_rb_workout(raw()).map(|v| Markdown(v.markdown_fallback()))
        }
        "briefing" => {
            interactive::briefing::parse_rb_briefing(raw()).map(|v| Markdown(v.markdown_fallback()))
        }
        "statblock" => tabletop::parse_rb_statblock(raw()).map(|v| Markdown(v.markdown_fallback())),
        "initiative" => {
            tabletop::parse_rb_initiative(raw()).map(|v| Markdown(v.markdown_fallback()))
        }
        "handout" => tabletop::parse_rb_handout(raw()).map(|v| Markdown(v.markdown_fallback())),
        "scene" => tabletop::parse_rb_scene(raw()).map(|v| Markdown(v.markdown_fallback())),
        _ => return None,
    };
    Some(Card {
        kind,
        source: raw(),
        content,
    })
}

#[derive(IntoElement)]
pub(super) struct View(pub(super) Arc<Card>, pub(super) Option<Reply>);

impl RenderOnce for View {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use Content::*;
        let card = &self.0;
        let reply = self.1.as_ref();
        let state = window.use_state(cx, |_, _| controls::State::default());
        let s = state.read(cx).clone();
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(muted(card.kind.to_uppercase()).flex_1())
            .child(controls::chip("source", "Source", s.source, &state, |s| {
                s.source = !s.source
            }))
            .child(copy("copy-source", "Copy source", card.source.clone()));
        let base = panel().child(header);
        let content = if s.source {
            return base.child(nested(controls::fenced(&card.source, None)));
        } else {
            match &card.content {
                Ok(value) => value,
                Err(e) => {
                    return base
                        .child(muted(e.to_string()))
                        .child(nested(controls::fenced(&card.source, None)));
                }
            }
        };
        match content {
            Markdown(text) => base.child(nested(text.clone())),
            Choices(v) => controls::choices(base, v, reply, reply.and_then(|r| r.next_user(cx))),
            Recommend(v) => controls::recommend(base, v, reply),
            Ask(v) => {
                if let Some(submitted) = v.submitted_answers(reply.and_then(|r| r.next_user(cx))) {
                    base.children(v.title.clone())
                        .children(v.fields.iter().map(|f| {
                            div()
                                .child(muted(f.label.clone()))
                                .child(submitted[&f.id].clone())
                        }))
                } else {
                    controls::ask(base, v, &state, &s, window, cx, reply)
                }
            }
            Quiz(v) => controls::quiz(base, v, &state, &s),
            Details(v) => base
                .child(controls::chip(
                    "details",
                    v.summary.clone(),
                    s.expanded.unwrap_or(v.default_open),
                    &state,
                    move_toggle(v.default_open),
                ))
                .when(s.expanded.unwrap_or(v.default_open), |b| {
                    b.child(nested(v.body.clone()))
                }),
            Tabs(v) => controls::tabs(
                base.children(v.title.clone()),
                v.tabs.iter().map(|t| t.label.clone()),
                &state,
                &s,
            )
            .children(v.tabs.get(s.index).map(|t| nested(t.body.clone()))),
            Code(v) => controls::tabs(
                base.children(v.title.clone()),
                v.tabs.iter().map(|t| t.label.clone()),
                &state,
                &s,
            )
            .children(
                v.tabs
                    .get(s.index)
                    .map(|t| nested(controls::fenced(&t.code, t.language.as_deref()))),
            ),
            Table(v) => displays::table(base, v, &state, &s),
            Tree(v) => displays::tree(base, v, &state, &s),
            Chart(v) => displays::chart(base, v, &state, &s),
            Stats(v) => displays::stats(base, v),
            Gauge(v) => displays::gauge(base, v),
            Palette(v) => displays::palette(base, v),
            Diff(v) => displays::diff(base, v),
            Links(title, items) => {
                base.children(title.clone())
                    .children(items.iter().enumerate().map(|(i, (label, url))| {
                        let row = div().child(label.clone());
                        if let Some(url) = url {
                            let link = url.clone();
                            row.child(muted(url.clone()).id(("link", i)).when(
                                safe_link(url),
                                |x| {
                                    x.cursor_pointer()
                                        .text_color(rgb(0x85bfff))
                                        .on_click(move |_, _, cx| cx.open_url(&link))
                                },
                            ))
                        } else {
                            row
                        }
                    }))
            }
        }
    }
}

fn move_toggle(default: bool) -> impl Fn(&mut controls::State) {
    move |s| s.expanded = Some(!s.expanded.unwrap_or(default))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unsupported_and_invalid_fences_keep_their_source() {
        assert!(parse("rust", None, "let x = 42;").is_none());
        assert!(parse("html-app", None, "<script>").is_none());
        let card = parse("choices", None, "- just one").unwrap();
        assert_eq!(card.source, "- just one");
        assert!(card.content.is_err());
    }
    #[test]
    fn accepts_aliases_and_preserves_summary_metadata() {
        let table = parse("DATA-TABLE", None, "Name,Count\nOne,1").unwrap();
        assert!(matches!(table.content, Ok(Content::Table(_))));
        let details = parse("details", Some("Read more"), "Body").unwrap();
        assert!(
            matches!(details.content,Ok(Content::Details(d)) if d.summary=="Read more" && d.body=="Body")
        );
    }
}
