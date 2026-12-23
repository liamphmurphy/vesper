use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use vesper_client_rich_blocks::graphs;

pub(super) struct Card {
    kind: String,
    source: String,
    content: Result<Content, RbError>,
}

pub(super) fn partial_ui(source: &str, target: Option<Target>) -> Option<View> {
    let layout = composed::Layout::parse(source, true).ok()?;
    Some(View(
        Arc::new(Card {
            kind: "ui".into(),
            source: source.into(),
            content: Ok(Content::Ui(Box::new(layout))),
        }),
        target,
    ))
}

pub(super) fn embedded(kind: &str, source: &str, streaming: bool) -> Option<Arc<Card>> {
    let card = parse(kind, None, source)?;
    if streaming && card.content.is_err() {
        return None;
    }
    Some(Arc::new(card))
}

pub(super) fn linked(title: String, source: String, table: displays::Table) -> Card {
    Card {
        kind: title,
        source,
        content: Ok(Content::Table(table)),
    }
}

enum Content {
    Ui(Box<composed::Layout>),
    Illustration(illustration::Drawing),
    Diagram(visual::Diagram),
    Compare(comparisons::RbCompareSpec),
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
    Forecast(Box<everyday::Forecast>),
    Scoreboard(charts::everyday::Scoreboard),
    Gauge(planning::RbGauge),
    Palette(planning::RbPalette),
    Diff(comparisons::RbDiffSpec),
    Table(displays::Table),
    Tree(comparisons::RbTreeSpec),
    Json(data::RbJsonTreeSpec),
    Http(data::RbHttpSpec),
    Kv(data::RbKvSpec),
    DataTable(data::RbDataTableSpec),
    Gallery(cards::RbGallerySpec),
    Products(cards::RbProductSpec),
    Pictures(comparisons::RbCompareImagesSpec),
    Research(cards::RbResearchPlanCard),
    Workflow(cards::RbWorkflowRunCard),
    SpaceMove(cards::RbSpaceMoveCard),
}

pub(super) fn parse(language: &str, meta: Option<&str>, source: &str) -> Option<Card> {
    use Content::*;
    let kind = streaming::rb_streaming_canonical_kind(language.to_owned());
    let info = meta.map(|m| format!("{language} {m}"));
    let raw = || source.to_owned();
    let invalid = || RbError::invalid(format!("Invalid {kind} block"));
    let content = match kind.as_str() {
        "ui" => composed::Layout::parse(source, false)
            .map(|v| Ui(Box::new(v)))
            .map_err(RbError::invalid),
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
        "forecast" => charts::everyday::forecast(source)
            .map(|f| Forecast(Box::new(everyday::Forecast::new(f)))),
        "scoreboard" => charts::everyday::scoreboard(source).map(Scoreboard),
        "gauge" => planning::parse_rb_gauge(raw()).map(Gauge),
        "palette" => planning::parse_rb_palette(raw()).map(Palette),
        "diff" => comparisons::parse_rb_diff(raw(), info).map(Diff),
        "datatable" => data::parse_rb_data_table(raw()).map(DataTable),
        "kv" => data::parse_rb_kv(raw()).map(Kv),
        "json-tree" => data::parse_rb_json_tree(raw(), info).map(Json),
        "tree" => comparisons::parse_rb_tree(raw(), info).map(Tree),
        "compare" => comparisons::parse_rb_compare(raw()).map(Compare),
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
        "space-move" => cards::parse_rb_space_move(raw())
            .map(SpaceMove)
            .ok_or_else(invalid),
        "product" => cards::parse_rb_product(raw())
            .map(Products)
            .ok_or_else(invalid),
        "gallery" => cards::parse_rb_gallery(raw())
            .map(Gallery)
            .ok_or_else(invalid),
        "compare-images" => comparisons::parse_rb_compare_images(raw()).map(Pictures),
        "http" => data::parse_rb_http(raw()).map(Http),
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
pub(super) struct View(pub(super) Arc<Card>, pub(super) Option<Target>);

pub(super) enum Target {
    Stored(Reply),
    // Each child has a stable identity within its enclosing ui card, including
    // when a chart's data changes or the child is hidden behind another tab.
    Embedded(Entity<controls::State>, Option<Reply>),
    // A live row can be inspected but has no durable message to act on.
    Streaming(Option<Entity<CardStates>>, usize, Option<Reply>),
}

impl Target {
    fn states<'a>(&self, cx: &'a App) -> Option<&'a CardStates> {
        match self {
            Self::Embedded(..) => None,
            Self::Streaming(states, ..) => states.as_ref().map(|s| s.read(cx)),
            Self::Stored(r) => Some(&r.current(r.owner.upgrade()?.read(cx))?.card_states),
        }
    }
}

impl RenderOnce for View {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use Content::*;
        let card = &self.0;
        let reply = match &self.1 {
            Some(Target::Stored(r) | Target::Embedded(_, Some(r))) => Some(r),
            _ => None,
        };
        let media_reply = match &self.1 {
            Some(Target::Streaming(_, _, live)) => live.as_ref(),
            _ => reply,
        };
        let live_turn = matches!(self.1, Some(Target::Streaming(..)));
        let state = self
            .1
            .as_ref()
            .and_then(|target| {
                let mut hash = DefaultHasher::new();
                if card.kind == "ui" {
                    // Stable while streaming and when resource snapshots arrive.
                    card.kind.hash(&mut hash);
                } else {
                    (&card.kind, &card.source).hash(&mut hash);
                }
                let key = match target {
                    Target::Embedded(entity, _) => return Some(entity.clone()),
                    Target::Streaming(_, offset, _) => (String::new(), *offset, hash.finish()),
                    Target::Stored(r) => (r.message.clone()?, r.offset, hash.finish()),
                };
                if let Some(entity) = target.states(cx)?.controls.borrow().get(&key).cloned() {
                    return Some(entity);
                }
                let entity = cx.new(|_| controls::State::default());
                target
                    .states(cx)?
                    .controls
                    .borrow_mut()
                    .insert(key, entity.clone());
                Some(entity)
            })
            .unwrap_or_else(|| window.use_state(cx, |_, _| controls::State::default()));
        let mut s = state.read(cx).clone();
        let visual = matches!(
            &card.content,
            Ok(Chart(..) | Diagram(_) | Illustration(_) | DataTable(_) | Table(_) | Annotate(_))
        );
        let viewer = viewer::Viewer::new(window, cx);
        if visual {
            s.large = viewer.full;
            s.fullscreen_height = f32::from(viewer.size.height);
        }
        let (width, measure) = frame::measure(window, cx);
        let compact = if viewer.full {
            viewer.size.width < px(900.)
        } else {
            width < 560.
        };
        let focus = window.use_keyed_state("result-focus", cx, |_, cx| cx.focus_handle());
        let focused = focus.read(cx).contains_focused(window, cx);
        let context_tools = card.content.is_ok() && !viewer.full && !s.source && !focused;
        let header = || {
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
            let header = div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .min_w_0()
                        .debug_selector(|| "result-title".into())
                        .when(has_data && compact, |v| v.w_full().flex_none())
                        .when(!has_data || !compact, |v| v.flex_1().truncate())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            chart
                                .and_then(|c| c.title.clone())
                                .or_else(|| plot.and_then(|p| p.title.clone()))
                                .unwrap_or_else(|| match card.content {
                                    Ok(Table(_)) => card.kind.clone(),
                                    _ if s.source => "Source".into(),
                                    _ => String::new(),
                                }),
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
                });
            let mut actions = div()
                .flex()
                .flex_wrap()
                .gap_1()
                .items_center()
                .when(context_tools, |d| {
                    d.opacity(0.).group_hover("rich-card", |d| d.opacity(1.))
                })
                .child(controls::chip(
                    "source",
                    if s.source { "Preview" } else { "Source" },
                    s.source,
                    &state,
                    |s| s.source = !s.source,
                ))
                .when(!visual, |h| {
                    h.child(copy("copy-source", "Copy source", card.source.clone()))
                });
            if let Ok(Chart(_, Some(graph))) = &card.content
                && !s.source
                && s.expanded != Some(true)
            {
                actions = actions.child(inspection::copy_plot(graph, &state, &s));
            }
            if chart.is_some() && !s.source {
                let original = self.0.clone();
                actions = actions.child(
                    Button::new("chart-export")
                        .small()
                        .ghost()
                        .label("Export…")
                        .dropdown_menu(move |mut menu, _, _| {
                            for graphic in [false, true] {
                                let card = original.clone();
                                let label = if graphic { "SVG" } else { "CSV" };
                                menu = menu.item(
                                    PopupMenuItem::new(if graphic {
                                        "Chart as SVG"
                                    } else {
                                        "Data as CSV"
                                    })
                                    .on_click(
                                        move |_, w, cx| {
                                            let Ok(Chart(v, diagram)) = &card.content else {
                                                return;
                                            };
                                            let Some(owner) = w
                                                .root::<gpui_component::Root>()
                                                .flatten()
                                                .and_then(|root| {
                                                    root.read(cx)
                                                        .view()
                                                        .clone()
                                                        .downcast::<Workspace>()
                                                        .ok()
                                                })
                                            else {
                                                return;
                                            };
                                            let data = displays::chart_export(
                                                v,
                                                diagram.as_ref(),
                                                graphic,
                                            );
                                            let filename =
                                                format!("Chart.{}", label.to_lowercase());
                                            owner.update(cx, |ws, cx| {
                                                ws.export_artwork(
                                                    filename,
                                                    data.into_bytes(),
                                                    w,
                                                    cx,
                                                )
                                            });
                                        },
                                    ),
                                );
                            }
                            menu
                        }),
                );
            }
            if visual {
                let button = viewer.button();
                let button = if has_data && s.expanded != Some(true) && !s.source {
                    button.debug_selector(|| "result-resize".into())
                } else {
                    button
                };
                let src = card.source.clone();
                actions = actions.child(div().flex().items_center().gap_1().child(button).child(
                    viewer::more().dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        move |menu, _, _| {
                            let src = src.clone();
                            menu.item(PopupMenuItem::new("Copy source").on_click(
                                move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(src.clone()))
                                },
                            ))
                        },
                    ),
                ));
            }
            header.child(actions)
        };
        let content = match &card.content {
            Ok(value) => value,
            Err(e) => {
                return panel()
                    .child(header())
                    .child(muted(e.to_string()))
                    .child(nested(controls::fenced(&card.source, None)));
            }
        };
        // Preserve editor, timer and selection state while inspecting source.
        let treatment = match content {
            Table(_) => frame::Presentation::Lightweight,
            _ => frame::presentation(&card.kind).unwrap_or(frame::Presentation::Contained),
        };
        let has_heading = viewer.full
            || matches!(content, Chart(..) | Table(_))
            || matches!(content, Diagram(d) if d.plot_spec.is_some());
        let base = frame::surface(treatment)
            .group("rich-card")
            .track_focus(focus.read(cx))
            .child(measure)
            .when(has_heading && !viewer.full, |b| b.child(header()));
        let view = match content {
            Illustration(v) => v.view(base, &state, &s, window, cx),
            Diagram(v) => v.explore(base, &state, &s, reply, window, cx),
            Timeline(v) => visual::timeline(base, v, &state, &s),
            Compare(v) => planning_cards::compare(base, v, &state, &s, window, cx),
            Scene(v) => story::scene(base, v, &state, &s),
            Handout(v) => story::handout(base, v, &state, &s, window, cx),
            Initiative(v) => story::initiative(base, v, &state, &s, window, cx),
            Statblock(v) => story::statblock(base, v, &state, &s, window, cx),
            Itinerary(v) => visual::itinerary(base, v, &state, &s, window, cx),
            Workout(v) => everyday::workout(base, v, &state, &s, window, cx),
            Recipe(v) => everyday::recipe(base, v, &state, &s, window, cx),
            Week(v) => planning_cards::week(base, v, &state, &s, reply, window, cx),
            Briefing(v) => briefing::view(base, v, &state, media_reply, window, cx),
            Annotate(v) => plans::annotate(base, v, &state, &s, reply, cx),
            Positions(v) => plans::positions(base, v),
            Decision(v) => planning_cards::decision(base, v, &state, &s, reply, window, cx),
            Estimate(v) => plans::estimate(base, v),
            Flame(v) => special::flame(base, v, &state, &s),
            Cron(v) => actions::cron(base, v, &state, &s),
            CodeTour(v) => special::tour(base, v, &state, &s),
            Logs(v) => special::logs(base, v, &state, &s),
            Stacktrace(v) => special::stacktrace(base, v, &state, &s),
            Changeset(v) => special::changeset(base, v),
            Run(v) => special::run(base, v, &state, &s),
            Choices(v) => controls::choices(base, v, reply, reply.and_then(|r| r.next_user(cx))),
            Recommend(v) => media_cards::recommend(base, v, &state, media_reply, window, cx, width),
            Ask(v) => {
                if let Some(submitted) = v.submitted_answers(reply.and_then(|r| r.next_user(cx))) {
                    controls::submitted_ask(base, v, &submitted)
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
            Code(v) => displays::code_group(base, v, &state, &s),
            DataTable(v) => displays::data_table(base, v, &state, &s),
            Kv(v) => displays::kv(base, v, &state, &s),
            Json(v) => displays::json_tree(base, v, &state, &s, window, cx),
            Http(v) => displays::http(base, v, &card.source, &state, &s, window, cx),
            Table(v) => displays::table(base, v, &state, &s),
            Tree(v) => displays::file_tree(base, v, &state, &s),
            Chart(v, diagram) => {
                let view = displays::chart(base, v, diagram.as_ref(), &state, &s);
                if diagram.as_ref().is_some_and(|g| g.axis.is_some()) {
                    inspection::reference(view, v, v.title.as_deref().unwrap_or("Chart"), &s, reply)
                } else {
                    view
                }
            }
            Ui(layout) => {
                layout.render(base, &state, &s, media_reply, live_turn, width, window, cx)
            }
            Forecast(f) => f.render(base, &state, &s, reply),
            Scoreboard(board) => everyday::scoreboard(base, board),
            Stats(v) => displays::stats(base, v, width, f32::from(window.rem_size()) / 16., &[]),
            Gauge(v) => planning_cards::gauge(base, v, &state, &s),
            Palette(v) => planning_cards::palette(base, v, &state, &s),
            Diff(v) => displays::diff(base, v, &card.source, &state, &s),
            Products(v) => media_cards::products(base, v, &state, media_reply, window, cx, width),
            Gallery(v) => media_cards::gallery(base, v, &state, media_reply, window, cx, width),
            Pictures(v) => plans::pictures(base, v, reply, window, cx),
            Workflow(v) => actions::workflow(base, v, reply, window, cx),
            SpaceMove(v) => actions::space_move(base, v, reply, window, cx),
            Research(v) => actions::research(base, v, &state, &s, reply, cx),
        };
        let result = if s.source {
            panel()
                .when(!viewer.full, |b| b.child(header()))
                .child(nested(controls::fenced(&card.source, None)))
        } else {
            view.when(!has_heading, |d| {
                d.child(frame::tools(
                    &state,
                    &card.source,
                    visual.then_some(&viewer),
                    focused,
                ))
            })
        };
        if viewer.full && visual {
            let toolbar = viewer::toolbar()
                .h_auto()
                .min_h(px(viewer::TOOLBAR_HEIGHT))
                .py_1()
                .child(div().flex_1().min_w_0().child(header()));
            let stage = div().flex_1().min_h_0().w_full().px_4().child(
                div()
                    .id("result-stage")
                    .size_full()
                    .overflow_y_scroll()
                    .child(result),
            );
            viewer.wrap_toolbar_keys(toolbar, stage, cx, |_, _, _| {})
        } else if visual {
            viewer.wrap(result, cx)
        } else {
            result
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
        assert!(matches!(table.content, Ok(Content::DataTable(_))));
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
