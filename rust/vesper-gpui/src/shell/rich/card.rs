use super::*;
use vesper_client_rich_blocks::graphs;

pub(super) struct Card {
    kind: String,
    source: String,
    content: Result<Content, RbError>,
}

pub(super) fn linked(title: String, source: String, table: displays::Table) -> Card {
    Card {
        kind: title,
        source,
        content: Ok(Content::Table(table)),
    }
}

enum Content {
    Illustration(illustration::Drawing),
    Diagram(visual::Diagram),
    Timeline(comparisons::RbTimelineSpec),
    Scene(Box<tabletop::RbScene>),
    Handout(Box<tabletop::RbHandout>),
    Initiative(Box<tabletop::RbInitiative>),
    Statblock(Box<tabletop::RbStatblock>),
    Itinerary(Box<interactive::itinerary::RbItinerary>),
    Workout(Box<interactive::workout::RbWorkout>),
    Recipe(Box<interactive::recipe::RbRecipe>),
    Week(Box<interactive::week::RbWeek>),
    Briefing(Box<interactive::briefing::RbBriefing>),
    Annotate(Box<planning::RbAnnotate>),
    Positions(Box<planning::RbPositions>),
    Decision(Box<planning::RbDecision>),
    Estimate(Box<planning::RbEstimate>),
    Flame(Box<engineering::RbFlame>),
    Cron(Box<engineering::RbCron>),
    CodeTour(Box<engineering::RbCodeTour>),
    Logs(Box<engineering::RbLogs>),
    Stacktrace(Box<engineering::RbStacktrace>),
    Changeset(Box<engineering::RbChangeset>),
    Run(Box<engineering::RbRun>),
    Recommend(cards::RbRecommendCard),
    Choices(cards::RbChoicesCard),
    Ask(interactive::ask::RbAsk),
    Quiz(interactive::quiz::RbQuiz),
    Tabs(data::RbTabsSpec),
    Code(data::RbCodeGroupSpec),
    Details(data::RbDetailsSpec),
    Chart(Box<charts::RbChartSpec>, Option<visual::Diagram>),
    Stats(charts::RbStatsSpec),
    Gauge(planning::RbGauge),
    Palette(planning::RbPalette),
    Diff(comparisons::RbDiffSpec),
    Table(displays::Table),
    Tree(displays::Tree),
    Gallery(cards::RbGallerySpec),
    Products(cards::RbProductSpec),
    Pictures(comparisons::RbCompareImagesSpec),
    Research(cards::RbResearchPlanCard),
    Workflow(cards::RbWorkflowRunCard),
}

pub(super) fn parse(language: &str, meta: Option<&str>, source: &str) -> Option<Card> {
    use Content::*;
    let kind = streaming::rb_streaming_canonical_kind(language.to_owned());
    let info = meta.map(|m| format!("{language} {m}"));
    let raw = || source.to_owned();
    let invalid = || RbError::invalid(format!("Invalid {kind} block"));
    let content = match kind.as_str() {
        "mermaid" | "svg-image" | "svg-steps" | "math" if source.len() <= 256 * 1024 => {
            let kind = vesper_client_scenes::embeds::em_block_classify(Some(kind.clone()))?;
            Ok(Illustration(illustration::Drawing::new(kind, source)))
        }
        "choices" => cards::parse_rb_choices(raw())
            .map(Choices)
            .ok_or_else(invalid),
        "ask" => interactive::ask::parse_rb_ask(raw()).map(Ask),
        "quiz" => interactive::quiz::parse_rb_quiz(raw()).map(Quiz),
        "tabs" => data::parse_rb_tabs(raw()).map(Tabs),
        "code-group" => data::parse_rb_code_group(raw()).map(Code),
        "details" => data::parse_rb_details(raw(), info).map(Details),
        "chart" => charts::parse_rb_chart(raw()).map(|v| {
            let diagram = visual::chart(&v);
            Chart(Box::new(v), diagram)
        }),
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
        "timeline" => comparisons::parse_rb_timeline(raw()).map(Timeline),
        "graph" => graphs::parse_rb_graph(raw())
            .map(visual::graph)
            .map(Diagram),
        "map" => charts::parse_rb_map(raw()).map(visual::map).map(Diagram),
        "plot" => graphs::parse_rb_plot(raw()).map(visual::plot).map(Diagram),
        "week" => interactive::week::parse_rb_week(raw()).map(|v| Week(Box::new(v))),
        "research-plan" => cards::parse_rb_research_plan(raw())
            .map(Research)
            .ok_or_else(invalid),
        "recommend" => cards::parse_rb_recommend(raw())
            .map(Recommend)
            .ok_or_else(invalid),
        "workflow-run" => cards::parse_rb_workflow_run(raw())
            .map(Workflow)
            .ok_or_else(invalid),
        "product" => cards::parse_rb_product(raw())
            .map(Products)
            .ok_or_else(invalid),
        "gallery" => cards::parse_rb_gallery(raw())
            .map(Gallery)
            .ok_or_else(invalid),
        "compare-images" => comparisons::parse_rb_compare_images(raw()).map(Pictures),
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
        "run" => engineering::parse_rb_run(raw()).map(|v| Run(Box::new(v))),
        "logs" => engineering::parse_rb_logs(raw()).map(|v| Logs(Box::new(v))),
        "changeset" => engineering::parse_rb_changeset(raw()).map(|v| Changeset(Box::new(v))),
        "stacktrace" => engineering::parse_rb_stacktrace(raw()).map(|v| Stacktrace(Box::new(v))),
        "flame" => engineering::parse_rb_flame(raw()).map(|v| Flame(Box::new(v))),
        "code-tour" => engineering::parse_rb_code_tour(raw()).map(|v| CodeTour(Box::new(v))),
        "cron" => engineering::parse_rb_cron(raw()).map(|v| Cron(Box::new(v))),
        "decision" => planning::parse_rb_decision(raw()).map(|v| Decision(Box::new(v))),
        "positions" => planning::parse_rb_positions(raw()).map(|v| Positions(Box::new(v))),
        "estimate" => planning::parse_rb_estimate(raw()).map(|v| Estimate(Box::new(v))),
        "annotate" => planning::parse_rb_annotate(raw()).map(|v| Annotate(Box::new(v))),
        "recipe" => interactive::recipe::parse_rb_recipe(raw()).map(|v| Recipe(Box::new(v))),
        "itinerary" => {
            interactive::itinerary::parse_rb_itinerary(raw()).map(|v| Itinerary(Box::new(v)))
        }
        "workout" => interactive::workout::parse_rb_workout(raw()).map(|v| Workout(Box::new(v))),
        "briefing" => {
            interactive::briefing::parse_rb_briefing(raw()).map(|v| Briefing(Box::new(v)))
        }
        "statblock" => tabletop::parse_rb_statblock(raw()).map(|v| Statblock(Box::new(v))),
        "initiative" => tabletop::parse_rb_initiative(raw()).map(|v| Initiative(Box::new(v))),
        "handout" => tabletop::parse_rb_handout(raw()).map(|v| Handout(Box::new(v))),
        "scene" => tabletop::parse_rb_scene(raw()).map(|v| Scene(Box::new(v))),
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
        let chart = if let Ok(Chart(v, _)) = &card.content {
            Some(v)
        } else {
            None
        };
        let plot = match &card.content {
            Ok(Diagram(g)) => g.plot_spec.as_deref(),
            _ => None,
        };
        let has_data = chart.is_some() || plot.is_some();
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .min_w_0()
                    .debug_selector(|| "result-title".into())
                    .when(has_data, |v| v.w_full().flex_none())
                    .when(!has_data, |v| v.flex_1().truncate())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        chart
                            .and_then(|c| c.title.clone())
                            .or_else(|| plot.and_then(|p| p.title.clone()))
                            .unwrap_or_else(|| card.kind.replace('-', " ").to_uppercase()),
                    ),
            )
            .when(has_data && !s.source, |h| {
                h.child(
                    controls::chip(
                        "mode",
                        if s.expanded == Some(true) {
                            if plot.is_some() { "Plot" } else { "Chart" }
                        } else {
                            "Data"
                        },
                        false,
                        &state,
                        |s| s.expanded = Some(!s.expanded.unwrap_or(false)),
                    )
                    .debug_selector(|| "result-mode".into()),
                )
                .when(s.expanded != Some(true), |h| {
                    h.child(
                        controls::chip(
                            "expand-chart",
                            if s.large { "Fit" } else { "Enlarge" },
                            false,
                            &state,
                            |s| s.large = !s.large,
                        )
                        .debug_selector(|| "result-resize".into()),
                    )
                })
            })
            .child(controls::chip("source", "Source", s.source, &state, |s| {
                s.source = !s.source
            }))
            .child(copy("copy-source", "Copy source", card.source.clone()));
        if let Ok(Chart(_, Some(graph))) = &card.content
            && !s.source
            && s.expanded != Some(true)
        {
            header = header.child(inspection::copy_plot(graph, &state, &s));
        }
        if chart.is_some() && !s.source {
            for graphic in [false, true] {
                let card = self.0.clone();
                let label = if graphic { "SVG" } else { "CSV" };
                header = header.child(
                    Button::new(label)
                        .small()
                        .ghost()
                        .label(label)
                        .accessibility_label(if graphic {
                            "Export labeled chart as SVG"
                        } else {
                            "Export chart data as CSV"
                        })
                        .tooltip(if graphic {
                            "Save graphic with values"
                        } else {
                            "Save all data"
                        })
                        .on_click(move |_, w, cx| {
                            let Ok(Chart(v, diagram)) = &card.content else {
                                return;
                            };
                            let Some(owner) =
                                w.root::<gpui_component::Root>().flatten().and_then(|root| {
                                    root.read(cx).view().clone().downcast::<Workspace>().ok()
                                })
                            else {
                                return;
                            };
                            let data = displays::chart_export(v, diagram.as_ref(), graphic);
                            let filename = format!("Chart.{}", label.to_lowercase());
                            owner.update(cx, |ws, cx| {
                                ws.export_artwork(filename, data.into_bytes(), w, cx)
                            });
                        }),
                );
            }
        }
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
            Illustration(v) => v.view(base, &state, &s, window, cx),
            Diagram(v) => v.explore(base, &state, &s, window, cx),
            Timeline(v) => visual::timeline(base, v),
            Scene(v) => story::scene(base, v),
            Handout(v) => story::handout(base, v),
            Initiative(v) => story::initiative(base, v, &state, &s),
            Statblock(v) => story::statblock(base, v),
            Itinerary(v) => plans::itinerary(base, v, &state, &s),
            Workout(v) => plans::workout(base, v, &state, &s),
            Recipe(v) => plans::recipe(base, v, &state, &s),
            Week(v) => plans::week(base, v),
            Briefing(v) => briefing::view(base, v, &state, reply, window, cx),
            Annotate(v) => plans::annotate(base, v, &state, &s, reply, cx),
            Positions(v) => plans::positions(base, v),
            Decision(v) => plans::decision(base, v),
            Estimate(v) => plans::estimate(base, v),
            Flame(v) => special::flame(base, v, &state, &s),
            Cron(v) => special::cron(base, v),
            CodeTour(v) => special::tour(base, v, &state, &s),
            Logs(v) => special::logs(base, v, &state, &s),
            Stacktrace(v) => special::stacktrace(base, v, &state, &s),
            Changeset(v) => special::changeset(base, v),
            Run(v) => special::run(base, v, &state, &s),
            Choices(v) => controls::choices(base, v, reply, reply.and_then(|r| r.next_user(cx))),
            Recommend(v) => controls::recommend(base, v, reply, cx),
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
            Quiz(v) => controls::quiz(base, v, &state, &s, reply, cx),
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
            Chart(v, diagram) => displays::chart(base, v, diagram.as_ref(), &state, &s),
            Stats(v) => displays::stats(base, v),
            Gauge(v) => displays::gauge(base, v),
            Palette(v) => displays::palette(base, v),
            Diff(v) => displays::diff(base, v),
            Products(v) => plans::products(base, v, reply, cx),
            Gallery(v) => plans::gallery(base, v),
            Pictures(v) => plans::pictures(base, v, reply, window, cx),
            Workflow(v) => base.child(
                special::section()
                    .child(special::strong("Workflow input"))
                    .child(special::mono(v.workflow_id.clone()))
                    .child(v.input.clone())
                    .when_some(reply, |d, r| {
                        d.child(r.workflow_button(v.workflow_id.clone(), v.input.clone()))
                    }),
            ),
            Research(v) => base.child(special::strong(v.title.clone())).children(
                v.questions.iter().enumerate().map(|(i, q)| {
                    special::row()
                        .items_start()
                        .child(special::pill((i + 1).to_string(), special::BLUE))
                        .child(
                            special::stack()
                                .flex_1()
                                .gap_1()
                                .child(special::strong(q.label.clone()))
                                .child(q.question.clone()),
                        )
                }),
            ),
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

#[cfg(test)]
mod coverage {
    use super::*;
    #[test]
    fn every_specialist_example_parses_as_a_native_card() {
        let protocol = include_str!("../../../../../protocol/rich_blocks_skill.md");
        let mut count = 0;
        for block in protocol.split("```").skip(1).step_by(2) {
            let (tag, body) = block.split_once('\n').unwrap();
            let c = parse(tag, None, body.trim_end()).expect(tag);
            if let Err(err) = c.content {
                panic!("{tag} {err}")
            }
            count += 1;
        }
        assert!(count >= 24);
    }

    #[test]
    fn all_chart_types_and_diagrams_have_visual_output() {
        for kind in [
            "graph",
            "map",
            "plot",
            "timeline",
            "bar",
            "stacked-bar",
            "line",
            "area",
            "stacked-area",
            "scatter",
            "histogram",
            "heatmap",
            "calendar-heatmap",
            "radar",
            "sparkline",
            "waterfall",
            "sankey",
        ] {
            let fixture = samples::fixture(kind);
            let (tag, body) = fixture.trim_matches('`').split_once('\n').unwrap();
            let card = parse(tag, None, body.trim()).unwrap();
            if let Ok(Content::Chart(v, graph)) = &card.content {
                let svg = displays::chart_export(v, graph.as_ref(), true);
                assert!(svg.contains("<text"), "{kind}");
                usvg::Tree::from_data(svg.as_bytes(), &usvg::Options::default()).unwrap();
                assert!(
                    displays::chart_export(v, graph.as_ref(), false).contains("\r\n"),
                    "{kind}"
                );
            }
            match card.content {
                Ok(Content::Diagram(_) | Content::Timeline(_) | Content::Chart(_, Some(_))) => {}
                Ok(Content::Chart(c, None))
                    if c.sankey.is_some() || c.sparkline_values.len() > 1 => {}
                Err(e) => panic!("{kind} {e}"),
                _ => panic!("Expected a visual for {kind}"),
            }
        }
    }
}
