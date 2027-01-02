use super::*;
use crate::shell::features::Features;
use crate::shell::style as hig;
mod clock;
mod sky;
use gpui::Anchor;
use gpui_base::Popover;
use vesper_client_shell::workspace::home::*;
pub(super) struct Home {
    pub(super) lens: &'static str,
    pub(super) scroll: ScrollHandle,
    pub(super) app: Option<String>,
    pub(super) inspector: apps::Inspector,
    pub(super) calendar: bool,
    clock: Option<gpui::Task<()>>,
}
impl Home {
    pub(super) fn new() -> Self {
        Self {
            lens: "all",
            scroll: ScrollHandle::new(),
            app: None,
            inspector: Default::default(),
            calendar: false,
            clock: None,
        }
    }
}
/// A tool that lives behind All tools until it's pinned (or the secondary
/// preference shows every tool).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell::hub) enum HomeTool {
    Reviews,
    WarRoom,
    Page(Destination),
}
pub(in crate::shell::hub) const HOME_TOOLS: [HomeTool; 9] = [
    HomeTool::Reviews,
    HomeTool::Page(Destination::Scheduled),
    HomeTool::WarRoom,
    HomeTool::Page(Destination::Recorder),
    HomeTool::Page(Destination::Reports),
    HomeTool::Page(Destination::Evals),
    HomeTool::Page(Destination::Http),
    HomeTool::Page(Destination::Clusters),
    HomeTool::Page(Destination::Desktops),
];
impl HomeTool {
    fn route(self) -> Route {
        match self {
            Self::Reviews => Route::Reviews,
            Self::WarRoom => Route::War,
            Self::Page(p) => Route::Page(p),
        }
    }
    pub(in crate::shell::hub) fn href(self) -> String {
        match self {
            Self::Reviews => "/prs".into(),
            Self::WarRoom => "/war-room".into(),
            Self::Page(p) => format!("/{}", p.slug()),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Reviews => "PR Workbench",
            Self::WarRoom => "War Room",
            Self::Page(p) => p.name(),
        }
    }
    fn glyph(self) -> Glyph {
        match self {
            Self::Reviews => Glyph::GitPullRequest,
            Self::WarRoom => Glyph::Users,
            Self::Page(p) => p.icon(),
        }
    }
}
/// The tools All tools lists: every one but those of features the workspace
/// turned off.
fn home_tools(features: &Features) -> Vec<HomeTool> {
    HOME_TOOLS
        .into_iter()
        .filter(|t| features.shows(t.route()))
        .collect()
}
/// The tools shown directly in the sidebar, in All tools order. A pin to a
/// turned-off feature's tool is kept, but not shown, until it's back on.
pub(in crate::shell::hub) fn pinned_home_tools(home: &Value, features: &Features) -> Vec<HomeTool> {
    let pinned = array(home, "pinned");
    home_tools(features)
        .into_iter()
        .filter(|t| home["secondary"] == true || pinned.iter().any(|p| *p == t.href()))
        .collect()
}
/// Custom apps pick one of the New app sheet's icons.
fn app_glyph(icon: &str) -> Glyph {
    match icon {
        "board" => Glyph::Kanban,
        "graph" => Glyph::ChartLine,
        "dollar" => Glyph::DollarSign,
        "bolt" => Glyph::Zap,
        "clock" => Glyph::Clock,
        "dice" => Glyph::Dices,
        _ => Glyph::LayoutDashboard,
    }
}
/// A stable color per space, so a space keeps its dot across launches.
fn space_color(id: &str) -> u32 {
    const COLORS: [u32; 6] = [
        hig::ORANGE,
        hig::RED,
        hig::GREEN,
        hig::BLUE,
        hig::VIOLET,
        hig::PINK,
    ];
    let hash = id.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    COLORS[hash as usize % COLORS.len()]
}
/// "Judy · fix/branch · PR #12", skipping whatever a run or push lacks.
fn run_detail(r: &Value) -> String {
    let pr = r["pr_number"].as_i64().map(|n| format!("PR #{n}"));
    [field(r, "persona_name"), field(r, "branch")]
        .into_iter()
        .map(str::to_owned)
        .chain(pr)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn group_with_add(title: &'static str, add: Button) -> Div {
    row()
        .pr_1()
        .child(sidebar_group(title).flex_1())
        .child(add.mt_3())
}
fn add_button(id: &'static str, label: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(hig::icon(Glyph::Plus, hig::SOFT, 13.))
        .tooltip(label)
        .accessibility_label(label)
}
impl Workspace {
    fn open_home_tool(&mut self, tool: HomeTool, w: &mut Window, cx: &mut Cx) {
        match tool {
            HomeTool::Reviews => self.show_route(Route::Reviews, w, cx),
            HomeTool::WarRoom => self.show_route(Route::War, w, cx),
            HomeTool::Page(p) => self.open_page(p, "", w, cx),
        }
    }
    fn toggle_home_pin(&mut self, tool: HomeTool, cx: &mut Cx) {
        let href = tool.href();
        let mut pinned: Vec<String> = array(&self.desktop.preferences["home"], "pinned")
            .iter()
            .filter_map(|p| p.as_str().map(str::to_owned))
            .collect();
        if pinned.contains(&href) {
            pinned.retain(|p| *p != href)
        } else {
            pinned.push(href)
        }
        self.preferences_request(json!({"patch":{"home":{"pinned":pinned}}}), cx)
    }
    /// The All tools row opens its list beside the sidebar, so rows below it
    /// never move.
    pub(super) fn all_tools(&self, cx: &Cx) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let pinned = pinned_home_tools(&self.desktop.preferences["home"], &self.features);
        let tools = home_tools(&self.features);
        let trigger = side_item("all-tools", "All tools", false)
            .icon(hig::icon(Glyph::LayoutGrid, hig::SOFT, 15.))
            .child(muted(tools.len().to_string()))
            .child(hig::icon(Glyph::ChevronRight, hig::SOFT, 12.));
        Popover::new("all-tools-popover")
            .anchor(Anchor::LeftCenter)
            .offset(px(10.))
            .trigger(trigger)
            .content(move |_, _, cx| {
                let state = cx.entity();
                let mut list = stack().gap(px(2.));
                for (i, &tool) in tools.iter().enumerate() {
                    let on = pinned.contains(&tool);
                    let (open, pin) = (view.clone(), view.clone());
                    let popup = state.clone();
                    list = list.child(
                        row()
                            .child(
                                side_item(("all-tool", i), tool.name(), false)
                                    .icon(hig::icon(tool.glyph(), hig::SOFT, 15.))
                                    .flex_1()
                                    .on_click(move |_, w, cx| {
                                        bubble::dismiss(&popup, w, cx);
                                        let _ = open
                                            .update(cx, |ws, cx| ws.open_home_tool(tool, w, cx));
                                    }),
                            )
                            .child(
                                Button::new(("pin-tool", i))
                                    .ghost()
                                    .xsmall()
                                    .icon(hig::icon(
                                        Glyph::Pin,
                                        if on { hig::BLUE } else { hig::SOFT },
                                        13.,
                                    ))
                                    .when(on, |b| b.bg(rgb(hig::SELECTED)))
                                    .tooltip(if on {
                                        "Unpin from sidebar"
                                    } else {
                                        "Pin to sidebar"
                                    })
                                    .accessibility_label(if on {
                                        format!("Unpin {}", tool.name())
                                    } else {
                                        format!("Pin {}", tool.name())
                                    })
                                    .on_click(move |_, _, cx| {
                                        let _ =
                                            pin.update(cx, |ws, cx| ws.toggle_home_pin(tool, cx));
                                    }),
                            ),
                    );
                }
                stack()
                    .w(rems(16.25))
                    .max_w(px(360.))
                    .p_2()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(hig::RAISED))
                    .text_color(rgb(TEXT))
                    .shadow_xl()
                    .child(bubble::header("All tools", state))
                    .child(
                        div()
                            .id("all-tools-scroll")
                            .max_h(px(400.))
                            .overflow_y_scroll()
                            .child(list),
                    )
                    .child(muted("Pin a tool to keep it in the sidebar.").px_2().pt_1())
            })
    }

    pub(super) fn home_side(&self, cx: &mut Cx) -> Div {
        let nav = stack();
        let nav = if self.in_app() {
            self.app_navigation(nav, cx)
        } else {
            nav
        };
        let quiet = |g: Glyph| hig::icon(g, hig::SOFT, 15.);
        let mut nav = nav
            .when(self.in_app() || self.hub.home.calendar, |v| {
                v.child(
                    side_item(
                        "go-home",
                        "Home",
                        self.hub.home.app.is_none() && !self.hub.home.calendar,
                    )
                    .icon(quiet(Glyph::House))
                    .on_click(cx.listener(|ws, _, w, cx| ws.show_route(Route::Home, w, cx))),
                )
            })
            .child(
                side_item("go-mission", "Mission Control", false)
                    .icon(quiet(Glyph::Inbox))
                    .on_click(cx.listener(|ws, _, w, cx| ws.show_route(Route::Mission, w, cx))),
            )
            .child(
                side_item("today", "Calendar", self.hub.home.calendar)
                    .icon(quiet(Glyph::Calendar))
                    .on_click(cx.listener(|s, _, w, cx| s.hub_open("/calendar", w, cx))),
            )
            .child(
                side_item("go-saved", "Saved pages", false)
                    .icon(quiet(Glyph::Bookmark))
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.area = sidebar::Area::Saved;
                        cx.notify()
                    })),
            )
            .child(sidebar_group("Tools"))
            .child(
                side_item("mail", "Mail Butler", false)
                    .icon(quiet(Glyph::Mail))
                    .on_click(cx.listener(|s, _, w, cx| s.hub_open("/mail", w, cx))),
            )
            .child(
                side_item("workflow-runs", "Workflows", false)
                    .icon(quiet(Glyph::Workflow))
                    .on_click(cx.listener(|s, _, w, cx| s.hub_open("/workflows", w, cx))),
            )
            .children(
                [
                    Destination::Learn,
                    Destination::Artifacts,
                    Destination::Canvases,
                ]
                .map(|p| {
                    side_item(p.slug(), p.name(), false)
                        .debug_selector(move || format!("home-{}", p.slug()))
                        .icon(quiet(p.icon()))
                        .on_click(cx.listener(move |s, _, w, cx| s.open_page(p, "", w, cx)))
                }),
            )
            .children(
                pinned_home_tools(&self.desktop.preferences["home"], &self.features)
                    .into_iter()
                    .map(|tool| {
                        side_item(tool.href(), tool.name(), false)
                            .icon(quiet(tool.glyph()))
                            .on_click(cx.listener(move |s, _, w, cx| s.open_home_tool(tool, w, cx)))
                    }),
            )
            .child(self.all_tools(cx));
        let apps = self.hub.rows("Apps", "apps");
        nav = nav.child(group_with_add(
            "Apps",
            add_button("create-app", "New app")
                .disabled(self.client.is_none())
                .on_click(cx.listener(|s, _, w, cx| s.create_custom_app(w, cx))),
        ));
        nav = nav.children(apps.iter().enumerate().map(|(i, app)| {
            let slug = string(app, "slug");
            side_item(
                ("app", i),
                string(app, "name"),
                self.hub.home.app.as_ref() == Some(&slug),
            )
            .icon(quiet(app_glyph(field(app, "icon"))))
            .debug_selector(move || format!("home-app-{i}"))
            .tooltip(string(app, "description"))
            .on_click(cx.listener(move |ws, _, w, cx| ws.home_app(&slug, w, cx)))
        }));
        nav.child(group_with_add(
            "Spaces",
            add_button("create-space", "New space")
                .on_click(cx.listener(|s, _, w, cx| s.create_space(w, cx))),
        ))
        .children(self.spaces.iter().enumerate().map(|(i, space)| {
            let id = space.id.clone();
            side_item_led(
                ("home-space", i),
                space.name.clone(),
                false,
                div()
                    .flex_none()
                    .size(px(9.))
                    .mx(px(3.))
                    .rounded(px(3.))
                    .bg(rgb(space_color(&space.id))),
            )
            .on_click(cx.listener(move |s, _, w, cx| s.show_spaces(Some(id.clone()), w, cx)))
        }))
    }
    pub(in crate::shell::hub) fn create_custom_app(&mut self, w: &mut Window, cx: &mut Cx) {
        use vesper_client_shell::workspace::apps_and_setup::*;
        let sh = Sheet::new(
            "New app",
            "Start with an empty workspace, a tracker or a financial ledger.",
        )
        .choices(
            "Starter",
            vec![
                ("blank".into(), "Blank".into()),
                ("tracker".into(), "Tracker".into()),
                ("ledger".into(), "Ledger".into()),
            ],
            vec!["blank".into()],
            false,
        )
        .line("Name", "", w, cx)
        .line("Slug · defaults to the name", "", w, cx)
        .choices(
            "Icon",
            [
                ("dashboard", "▦ Dashboard"),
                ("board", "▥ Board"),
                ("graph", "⌁ Graph"),
                ("dollar", "$ Finance"),
                ("bolt", "ϟ Bolt"),
                ("clock", "◷ Clock"),
                ("dice", "⚄ Dice"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
            vec!["dashboard".into()],
            false,
        )
        .line("Description · optional", "", w, cx);
        self.show_sheet(
            sh.action("Create app", |s, f, w, cx| {
                let name = f[1].trim();
                if name.is_empty() {
                    return Err("Enter an app name.".into());
                }
                let slug = if f[2].trim().is_empty() {
                    sh_ws_apps_slugify(name.into())
                } else {
                    f[2].trim().to_ascii_lowercase()
                };
                if let Some(e) = sh_ws_apps_validate_slug(slug.clone()) {
                    return Err(e);
                }
                if s.hub.rows("Apps", "apps").iter().any(|v| v["slug"] == slug) {
                    return Err("That slug is in use. Choose another.".into());
                }
                let data =
                    json!({"name":name,"slug":slug,"template":f[0],"icon":f[3],"description":f[4]});
                s.sheet_request(
                    Method::POST,
                    "/api/v1/custom-apps".into(),
                    Some(data),
                    w,
                    cx,
                    move |s, _, w, cx| {
                        s.close_sheet(cx);
                        s.fetch_hub("Apps", "custom-apps".into(), w, cx);
                        s.home_app(&slug, w, cx)
                    },
                );
                Ok(())
            }),
            w,
            cx,
        )
    }
    pub(super) fn home_app(&mut self, slug: &str, w: &mut Window, cx: &mut Cx) {
        if !valid(slug) {
            return;
        }
        if self.route() != Some(Route::Home) {
            self.show_route(Route::Home, w, cx)
        }
        if self.hub.home.app.as_deref() == Some(slug) {
            return;
        }
        self.reset_app();
        self.overlay_sidebar = false;
        self.hub.home.calendar = false;
        self.hub.home.app = Some(slug.into());
        self.fetch_hub("App", format!("custom-apps/{slug}"), w, cx);
        cx.notify()
    }
    pub(in crate::shell) fn send_home(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.route() != Some(Route::Home) || self.client.is_none() || self.desktop.offline {
            return;
        }
        let home = &self.pages[self.nav.current()];
        let text = home.editor.read(cx).value().to_string();
        if home.pasting > 0 || text.trim().is_empty() {
            return;
        }
        let editor = home.editor.clone();
        let choice = home.options.clone();
        let raw = text.clone();
        let Some(text) = self.command_body(self.nav.current(), text, w, cx) else {
            cx.notify();
            return;
        };
        let home = &mut self.pages[self.nav.current()];
        home.options.files.clear();
        home.options.context_refs.clear();
        home.options.research = false;
        self.new_with_options(None, choice, w, cx);
        let chat = &mut self.pages[self.nav.current()];
        editor.update(cx, |s, cx| s.set_value("", w, cx));
        chat.begin_send(raw, text, w, cx);
        cx.notify();
    }
    fn home_prompt(&self, cx: &mut Cx) -> Stateful<Div> {
        let index = self.nav.current();
        let doc = &self.pages[index];
        stack()
            .id(("home-composer", index))
            .debug_selector(|| "home-composer".into())
            .gap_1()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(16.))
            .px_3()
            .py_2()
            .in_focus(|v| v.border_color(rgb(BLUE)).shadow_sm())
            .when(!doc.options.files.is_empty() || doc.pasting > 0, |v| {
                v.child(self.attachments(index, cx))
            })
            .when_some(doc.notice.clone(), |v, n| v.child(muted(n)))
            .child(
                div()
                    .w_full()
                    .capture_action(cx.listener(|ws, e: &gpui_component::input::Enter, w, cx| {
                        if e.shift {
                            cx.propagate()
                        } else {
                            ws.send_home(w, cx)
                        }
                    }))
                    .child(
                        Textarea::new(&doc.editor)
                            .on_paste(self.paste_handler(index, cx))
                            .appearance(false)
                            .bordered(false)
                            .aria_label("Ask Vesper")
                            .h(px(32.)),
                    ),
            )
            .child(self.composer_bar(index, self.pane_width < 660., cx))
    }
    /// A Right now row: title over its detail, status and chevron on the right.
    fn home_run_row(
        &self,
        key: impl Into<ElementId>,
        title: String,
        detail: String,
        (status, color): (&'static str, u32),
        href: String,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        row()
            .id(key)
            .w_full()
            .gap_3()
            .px_2()
            .py_2()
            .rounded_lg()
            .border_t_1()
            .border_color(rgb(hig::LINE))
            .text_size(rems(13. / 16.))
            .cursor_pointer()
            .tab_index(0)
            .role(Role::Button)
            .aria_label(format!("{title}, {status}"))
            .focus_visible(row_focus)
            .hover(|v| v.bg(rgb(hig::HOVER)))
            .child(
                stack()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(label(title).truncate())
                    .when(!detail.is_empty(), |v| v.child(muted(detail).truncate())),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(color).opacity(0.11))
                    .text_color(rgb(color))
                    .child(status),
            )
            .child(hig::icon(Glyph::ChevronRight, MUTED, 15.))
            .on_click(cx.listener(move |s, _, w, cx| s.hub_open(&href, w, cx)))
    }
    fn home_link(
        &self,
        key: impl Into<ElementId>,
        title: String,
        detail: String,
        href: String,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        stack()
            .id(key)
            .w_full()
            .px_3()
            .py_2()
            .rounded_lg()
            .text_size(rems(13. / 16.))
            .gap(px(3.))
            .child(label(title))
            .when(!detail.is_empty(), |v| v.child(muted(detail)))
            .when(!href.is_empty(), |v| {
                v.cursor_pointer()
                    .tab_index(0)
                    .role(Role::Button)
                    .focus_visible(row_focus)
                    .hover(|v| v.bg(rgb(hig::HOVER)))
                    .on_click(cx.listener(move |s, _, w, cx| s.hub_open(&href, w, cx)))
            })
    }
    pub(super) fn home_feed(&self, slug: Option<&str>, cx: &mut Cx) -> Div {
        let mut feed = stack().gap_3().child(
            label(if slug.is_some() {
                "From this app"
            } else {
                "For you"
            })
            .text_size(rems(1.)),
        );
        let mut any = false;
        for (i, c) in self
            .hub
            .rows("Home", "cards")
            .iter()
            .enumerate()
            .filter(|(_, c)| slug.is_none_or(|s| c["source_slug"] == s))
        {
            any = true;
            let id = string(c, "id");
            let mut tile = card()
                .gap_1()
                .child(
                    row()
                        .px_3()
                        .child(muted(string(c, "source_label")).flex_1())
                        .when(c["dismissible"] == true && valid(&id), |v| {
                            v.child(button(("dismiss-card", i), "Dismiss").on_click(cx.listener(
                                move |s, _, w, cx| {
                                    s.hub_write(
                                        Method::POST,
                                        format!("home/cards/{id}/dismiss"),
                                        None,
                                        w,
                                        cx,
                                    )
                                },
                            )))
                        }),
                )
                .child(self.home_link(
                    ("card", i),
                    string(c, "title"),
                    string(c, "subtitle"),
                    string(c, "href"),
                    cx,
                ));
            let metric = field(c, "metric_value");
            let delta = field(c, "metric_delta");
            if !metric.is_empty() {
                tile = tile.child(
                    row()
                        .flex_wrap()
                        .px_3()
                        .child(label(metric.to_owned()).text_size(rems(26. / 16.)))
                        .when(!delta.is_empty(), |v| {
                            v.child(
                                muted(delta.to_owned())
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .bg(rgb(hig::SELECTED))
                                    .text_color(rgb(BLUE)),
                            )
                        }),
                );
            }
            let points = array(c, "sparkline")
                .iter()
                .filter_map(Value::as_f64)
                .filter(|x| x.is_finite())
                .collect::<Vec<_>>();
            if points.len() > 1 {
                tile = tile.child(rich::sparkline(i, string(c, "title"), &points).px_3());
            }
            if !field(c, "href").is_empty() {
                let href = string(c, "href");
                tile = tile.child(
                    row().justify_end().child(
                        button(("source", i), "Open source →")
                            .text_color(rgb(BLUE))
                            .on_click(cx.listener(move |s, _, w, cx| s.hub_open(&href, w, cx))),
                    ),
                );
            }
            for (j, it) in array(c, "items")
                .iter()
                .chain(array(c, "actions"))
                .enumerate()
            {
                tile = tile.child(self.home_link(
                    SharedString::from(format!("card-{i}-{j}")),
                    string(it, "label"),
                    string(it, "detail"),
                    string(it, "href"),
                    cx,
                ))
            }
            feed = feed.child(tile);
        }
        if !any {
            feed = feed.child(
                muted("No cards in this lens yet.")
                    .p_3()
                    .rounded_lg()
                    .bg(rgb(BG)),
            )
        }
        feed
    }
    pub(super) fn home_screen(&self, width: f32, cx: &mut Cx) -> Div {
        if let Some(slug) = self.hub.home.app.as_deref() {
            return self.app_screen(slug, width, cx);
        }
        let scale = f32::from(gpui_component::Theme::global(cx).font_size) / 16.;
        let summary = self.hub.data("Home");
        let counts = &summary["counts"];
        let home = &self.hub.home;
        let now = clock::now();
        let container = stack().flex_1();
        let mut content = stack()
            .gap(px(26.))
            .w_full()
            .max_w(px(1070.))
            .px(px(if width > 800. { 35. } else { 18. }))
            .pt(px(34.))
            .pb_5();
        {
            let (greeting, detail) = clock::welcome(&now, &self.account.name, home.lens, summary);
            let top = stack()
                .gap_2()
                .child(muted(now.strftime("%A, %B %-d").to_string()).text_size(rems(13. / 16.)))
                .child(
                    label(greeting)
                        .font_weight(FontWeight::BOLD)
                        .text_size(rems(if width < 600. * scale { 1.5 } else { 1.75 })),
                )
                .when(!detail.is_empty(), |v| {
                    v.child(muted(detail).text_size(rems(14. / 16.)).max_w(px(520.)))
                });
            let starters = self.starter_cards(self.nav.current(), width < 660. * scale, true, cx);
            content = content
                .child(top)
                .child(self.home_prompt(cx))
                .children(starters.map(|cards| cards.mt_1()));
            let runs = array(summary, "active_runs");
            let pushes = array(summary, "pending_pushes");
            if sh_ws_home_shows_engineering_hero(
                home.lens.into(),
                !runs.is_empty(),
                !pushes.is_empty(),
            ) {
                let pill = |text: String, color: u32| {
                    div()
                        .px(px(8.))
                        .py(px(1.))
                        .rounded_full()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(rgb(color).opacity(0.14))
                        .text_color(rgb(color))
                        .child(text)
                };
                let mut header = row().gap_2().child(label("Right now"));
                if !runs.is_empty() {
                    header = header.child(pill(
                        hig::count(runs.len() as i64, "running", "running"),
                        GREEN,
                    ));
                }
                if !pushes.is_empty() {
                    header = header.child(pill(
                        hig::count(pushes.len() as i64, "pending push", "pending pushes"),
                        hig::VIOLET,
                    ));
                }
                let mut live = card().gap_0().child(header.pb_2());
                let rows = runs
                    .iter()
                    .map(|r| (r, "Running", GREEN))
                    .chain(pushes.iter().map(|r| (r, "Push", hig::VIOLET)));
                for (i, (r, status, color)) in rows.enumerate() {
                    live = live.child(self.home_run_row(
                        ("active", i),
                        string(r, "title"),
                        run_detail(r),
                        (status, color),
                        format!("/chat/{}", field(r, "chat_id")),
                        cx,
                    ))
                }
                content = content.child(live);
            }
            let glance = sh_ws_home_queue_glance(
                n(counts, "approvals"),
                n(counts, "knowledge_reviews"),
                n(counts, "mail_followups"),
            );
            let items = array(summary, "waiting_items");
            // The server sends only the first eight requests.
            let waiting_count = n(counts, "total_waiting").max(items.len() as i64);
            let mut filters = hig::segmented_bar().flex_wrap();
            for lens in ["all", "personal", "engineering"] {
                filters = filters.child(
                    hig::segmented_item(
                        lens,
                        sh_ws_home_lens_label(lens.into()),
                        home.lens == lens,
                    )
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.hub.home.lens = lens;
                        ws.hub.data.remove("Home");
                        ws.refresh_hub(w, cx);
                        cx.notify()
                    })),
                );
            }
            let mut waiting = stack().gap_2().child(
                row()
                    .flex_wrap()
                    .child(
                        button("home-mission", "Needs you")
                            .text_size(rems(1.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .px_0()
                            .tooltip("Open Mission Control")
                            .on_click(
                                cx.listener(|ws, _, w, cx| ws.show_route(Route::Mission, w, cx)),
                            ),
                    )
                    .when(waiting_count > 0, |v| {
                        v.child(
                            muted(waiting_count.to_string())
                                .px_1()
                                .rounded(px(4.))
                                .bg(rgb(hig::CAUTION))
                                .text_color(rgb(hig::ORANGE)),
                        )
                    })
                    .child(div().flex_1())
                    .child(filters),
            );
            if summary.is_null() {
                if self.hub.pending.contains_key("Home") {
                    waiting = waiting.child(muted("Loading your day…"));
                } else if self.hub.failed.contains(&"Home") {
                    waiting = waiting.child(
                        row()
                            .flex_wrap()
                            .child(
                                muted("Couldn’t load decisions and today’s agenda.")
                                    .text_color(rgb(hig::ORANGE)),
                            )
                            .child(button("retry-home", "Retry").on_click(cx.listener(
                                |ws, _, w, cx| {
                                    ws.refresh_home_summary(w, cx);
                                    cx.notify();
                                },
                            ))),
                    );
                }
            } else if items.is_empty() {
                let (icon, tone) = if glance.is_clear {
                    (Glyph::CircleCheck, GREEN)
                } else {
                    (Glyph::Inbox, hig::ORANGE)
                };
                waiting = waiting.child(
                    row().child(hig::tile(icon, tone, 32.)).child(
                        self.home_link(
                            "queue-link",
                            glance.title,
                            glance.detail,
                            "/mission".into(),
                            cx,
                        )
                        .flex_1(),
                    ),
                );
            }
            let mut queue = stack()
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER))
                .rounded(px(12.));
            for (i, item) in items.iter().enumerate() {
                let (glyph, color) = match field(item, "kind") {
                    "approval" => (Glyph::Activity, BLUE),
                    "push_request" => (Glyph::GitPullRequest, BLUE),
                    "reminder" | "event" | "calendar_proposal" => (Glyph::Calendar, hig::ORANGE),
                    "knowledge_review" => (Glyph::BookOpen, BLUE),
                    _ => (Glyph::Inbox, hig::VIOLET),
                };
                let href = string(item, "href");
                let mission_id = string(item, "id");
                let mut link = row()
                    .w_full()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .when(i > 0, |v| v.border_t_1().border_color(rgb(hig::LINE)))
                    .child(hig::tile(glyph, color, 32.))
                    .child(
                        self.home_link(
                            ("waiting", i),
                            string(item, "title"),
                            string(item, "subtitle"),
                            href.clone(),
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    );
                let id = string(item, "target_id");
                if item["action_kind"] == "complete_reminder" && valid(&id) {
                    link = link.child(
                        button(("done-waiting", i), "Done")
                            .text_color(rgb(GREEN))
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.hub_write(
                                    Method::PATCH,
                                    format!("calendar/reminders/{id}"),
                                    Some(json!({"completed":true})),
                                    w,
                                    cx,
                                )
                            })),
                    );
                } else if !href.is_empty() {
                    let action = match field(item, "action_label") {
                        "" => "Review",
                        name => name,
                    };
                    link = link.child(
                        button(("open-waiting", i), action.to_owned())
                            .text_size(rems(12. / 16.))
                            .text_color(rgb(BLUE))
                            .bg(rgb(hig::SELECTED))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if href == "/mission" && mission_id.starts_with("inbox:") {
                                    s.open_waiting_item(&mission_id, w, cx)
                                } else {
                                    s.hub_open(&href, w, cx)
                                }
                            })),
                    );
                }
                queue = queue.child(link);
            }
            if !items.is_empty() {
                waiting = waiting.child(queue);
            }
            if waiting_count > items.len() as i64 {
                waiting = waiting.child(
                    row().child(
                        button(
                            "all-waiting",
                            format!(
                                "Showing {} of {waiting_count} · Open Mission Control",
                                items.len()
                            ),
                        )
                        .text_color(rgb(BLUE))
                        .on_click(cx.listener(|s, _, w, cx| s.show_route(Route::Mission, w, cx))),
                    ),
                );
            }
            let mut today = stack().gap_3().child(
                row()
                    .flex_wrap()
                    .child(label("Today").text_size(rems(1.)))
                    .child(div().flex_1())
                    .child(
                        tool("Open calendar", hig::icon(Glyph::Calendar, MUTED, 16.))
                            .on_click(cx.listener(|s, _, w, cx| s.hub_open("/calendar", w, cx))),
                    ),
            );
            if array(summary, "today_events").is_empty()
                && array(summary, "today_reminders").is_empty()
            {
                today = today.child(muted("No calendar events remaining today."))
            }
            for (i, e) in array(summary, "today_events").iter().enumerate() {
                let time = if e["all_day"] == true {
                    "All day".into()
                } else {
                    field(e, "start_at")
                        .parse::<jiff::Timestamp>()
                        .map(|t| {
                            t.to_zoned(now.time_zone().clone())
                                .strftime("%-I:%M %p")
                                .to_string()
                        })
                        .unwrap_or_default()
                };
                today = today.child(
                    row()
                        .id(("today-event", i))
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(string(e, "title"))
                        .focus_visible(row_focus)
                        .cursor_pointer()
                        .rounded(px(7.))
                        .py_1()
                        .hover(|v| v.bg(rgb(hig::HOVER)))
                        .child(muted(time).w(rems(4.5)).flex_none())
                        .child(
                            stack()
                                .flex_1()
                                .min_w_0()
                                .pl_3()
                                .border_l(px(3.))
                                .border_color(rgb([BLUE, GREEN, hig::PINK, hig::ORANGE][i % 4]))
                                .child(label(string(e, "title")))
                                .when(!field(e, "location").is_empty(), |v| {
                                    v.child(muted(string(e, "location")))
                                }),
                        )
                        .child(hig::icon(Glyph::ChevronRight, MUTED, 14.))
                        .on_click(cx.listener(|s, _, w, cx| s.hub_open("/calendar", w, cx))),
                );
            }
            for (i, r) in array(summary, "today_reminders").iter().enumerate() {
                let id = string(r, "id");
                today = today.child(
                    row()
                        .child(
                            label(string(r, "title"))
                                .flex_1()
                                .truncate()
                                .when(r["overdue"] == true, |v| v.text_color(rgb(hig::RED))),
                        )
                        .child(button(("rem", i), "Done").disabled(!valid(&id)).on_click(
                            cx.listener(move |ws, _, w, cx| {
                                ws.hub_write(
                                    Method::PATCH,
                                    format!("calendar/reminders/{id}"),
                                    Some(json!({"completed":true})),
                                    w,
                                    cx,
                                )
                            }),
                        )),
                )
            }
            if home.calendar {
                return container.child(
                    div().id("agenda").size_full().overflow_y_scroll().child(
                        stack()
                            .p_5()
                            .gap_4()
                            .child(button("close-agenda", "‹ Home").on_click(cx.listener(
                                |s, _, _, cx| {
                                    s.hub.home.calendar = false;
                                    cx.notify()
                                },
                            )))
                            .child(label("Calendar").text_size(rems(25. / 16.)))
                            .child(today),
                    ),
                );
            }
            let mut left = stack().gap(px(26.)).child(waiting);
            if !array(summary, "today_events").is_empty()
                || !array(summary, "today_reminders").is_empty()
            {
                left = left.child(today);
            }
            let mut right = stack().gap(px(26.));
            let mut has_right = false;
            if !array(summary, "cards").is_empty() {
                right = right.child(self.home_feed(None, cx));
                has_right = true;
            }
            if home.lens != "personal" && !array(summary, "recent_coding_chats").is_empty() {
                has_right = true;
                right = right.child(
                    stack()
                        .gap_2()
                        .child(label("Continue").text_size(rems(1.)))
                        .children(
                            array(summary, "recent_coding_chats")
                                .iter()
                                .enumerate()
                                .map(|(i, r)| {
                                    row()
                                        .border_b_1()
                                        .border_color(rgb(hig::LINE))
                                        .py_1()
                                        .child(hig::tile(
                                            Glyph::MessageSquare,
                                            if i % 2 == 0 { BLUE } else { hig::PINK },
                                            32.,
                                        ))
                                        .child(
                                            self.home_link(
                                                ("recent", i),
                                                string(r, "title"),
                                                string(r, "repo_label"),
                                                format!("/chat/{}", field(r, "chat_id")),
                                                cx,
                                            )
                                            .flex_1(),
                                        )
                                }),
                        ),
                );
            }
            content = content.child(if !has_right {
                left
            } else if width >= 710. * scale {
                row()
                    .items_start()
                    .gap(px(34.))
                    .child(left.flex_1())
                    .child(right.flex_1())
            } else {
                stack().gap_4().child(left).child(right)
            });
        }
        container.child(
            div()
                .id("home-content")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&home.scroll)
                .child(
                    div()
                        .relative()
                        .flex()
                        .justify_center()
                        .child(sky::view(width, now.hour()))
                        .child(content),
                ),
        )
    }
}

#[cfg(test)]
mod sidebar_tests {
    use super::*;

    #[test]
    fn right_now_details_join_only_what_a_row_has() {
        assert_eq!(run_detail(&json!({"persona_name":"Judy"})), "Judy");
        assert_eq!(
            run_detail(&json!({"persona_name":"Judy","branch":"fix/a"})),
            "Judy · fix/a"
        );
        assert_eq!(
            run_detail(&json!({"branch":"fix/a","pr_number":12})),
            "fix/a · PR #12"
        );
        assert_eq!(run_detail(&json!({})), "");
    }

    #[test]
    fn sidebar_shows_pinned_tools_and_all_tools_keeps_every_one() {
        let all_on = Features::default();
        assert!(pinned_home_tools(&Value::Null, &all_on).is_empty());
        let home = json!({"pinned":["/recorder","/prs","/not-a-tool"]});
        assert_eq!(
            pinned_home_tools(&home, &all_on),
            [HomeTool::Reviews, HomeTool::Page(Destination::Recorder)],
            "pins appear in All tools order, and unknown pins are ignored"
        );
        let everything = json!({"secondary":true,"pinned":[]});
        assert_eq!(pinned_home_tools(&everything, &all_on), HOME_TOOLS);
        assert!(
            !HOME_TOOLS.iter().any(|t| matches!(
                t,
                HomeTool::Page(
                    Destination::Artifacts | Destination::Canvases | Destination::Designs
                )
            )),
            "fixed Home links and Knowledge shortcuts must not appear again as pins"
        );
    }

    // A turned-off feature's tool leaves All tools and the sidebar, and its
    // pin comes back with it.
    #[test]
    fn home_tools_leave_out_features_that_are_off() {
        use crate::shell::features::{RECORDER, WAR_ROOM};
        let off = Features::with_off(&[RECORDER, WAR_ROOM]);
        let tools = home_tools(&off);
        assert_eq!(tools.len(), HOME_TOOLS.len() - 2);
        assert!(!tools.contains(&HomeTool::WarRoom));
        assert!(!tools.contains(&HomeTool::Page(Destination::Recorder)));
        let home = json!({"pinned":["/recorder","/prs"]});
        assert_eq!(pinned_home_tools(&home, &off), [HomeTool::Reviews]);
        assert_eq!(
            pinned_home_tools(&home, &Features::default()),
            [HomeTool::Reviews, HomeTool::Page(Destination::Recorder)]
        );
    }

    #[test]
    fn spaces_keep_their_color_and_apps_their_icon() {
        let id = "01a28226-92ee-7729-8e47-5c554b8c9fda";
        assert_eq!(space_color(id), space_color(id));
        assert_ne!(space_color("a"), space_color("b"));
        assert_eq!(app_glyph("dollar"), Glyph::DollarSign);
        assert_eq!(app_glyph(""), Glyph::LayoutDashboard);
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn failed_home_can_retry_in_place(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1080.), px(810.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            |method, path, _| {
                assert_eq!(method, Method::GET);
                assert!(path.contains("home"));
                json!({"waiting_items":[],"lens":"all"})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.show_route(Route::Home, w, cx);
            s.client = Some(client);
            s.hub.failed.push("Home");
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let b = ui.debug_bounds("hub-Retry").unwrap();
    ui.simulate_click(b.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let hub = &ws.read(cx).hub;
        assert_eq!(hub.data("Home")["lens"], "all");
        assert!(!hub.failed.contains(&"Home"));
    });
    assert!(ui.debug_bounds("hub-Retry").is_none());
}
