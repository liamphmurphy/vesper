use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use vesper_client_scenes::character::ScCharacterState;
use vesper_client_shell::workspace::home::*;
pub(super) struct Home {
    pub(super) lens: &'static str,
    pub(super) scroll: ScrollHandle,
    pub(super) app: Option<String>,
    pub(super) inspector: apps::Inspector,
    pub(super) calendar: bool,
    reveal_tools: bool,
}
impl Home {
    pub(super) fn new() -> Self {
        Self {
            lens: "all",
            scroll: ScrollHandle::new(),
            app: None,
            inspector: Default::default(),
            calendar: false,
            reveal_tools: false,
        }
    }
}
impl Workspace {
    pub(in crate::shell::hub) fn visible_home_tool(&self, href: &str) -> bool {
        let home = &self.desktop.preferences["home"];
        self.hub.home.reveal_tools
            || home["secondary"] != false
            || array(home, "pinned").iter().any(|p| p == href)
    }

    pub(super) fn home_side(&self, cx: &mut Cx) -> Div {
        let nav = stack();
        #[cfg(target_os = "macos")]
        let nav = if self.in_app() {
            self.app_navigation(nav, cx)
        } else {
            nav
        };
        let mut nav = nav
            .child(
                side_item(
                    "go-home",
                    "Home",
                    self.hub.home.app.is_none() && !self.hub.home.calendar,
                )
                .icon(Icon::new(Glyph::House))
                .on_click(cx.listener(|ws, _, w, cx| ws.show_route(Route::Home, w, cx))),
            )
            .child(
                side_item("go-mission", "Mission Control", false)
                    .icon(Icon::new(Glyph::Inbox))
                    .on_click(cx.listener(|ws, _, w, cx| ws.show_route(Route::Mission, w, cx))),
            )
            .child(
                side_item("today", "Calendar", self.hub.home.calendar)
                    .icon(Icon::new(Glyph::Calendar))
                    .on_click(cx.listener(|s, _, w, cx| s.hub_open("/calendar", w, cx))),
            )
            .child(
                side_item("mail", "Mail Butler", false)
                    .icon(Icon::new(Glyph::Mail))
                    .on_click(cx.listener(|s, _, w, cx| s.hub_open("/mail", w, cx))),
            )
            .child(
                side_item("workflow-runs", "Workflows", false)
                    .icon(Icon::new(Glyph::Layers))
                    .on_click(cx.listener(|s, _, w, cx| s.hub_open("/workflows", w, cx))),
            )
            .when(
                self.desktop.preferences["home"]["secondary"] == false,
                |d| {
                    let expanded = self.hub.home.reveal_tools;
                    d.child(
                        side_item(
                            "more-tools",
                            if expanded {
                                "Fewer tools"
                            } else {
                                "More tools"
                            },
                            false,
                        )
                        .icon(Icon::new(Glyph::Layers))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.hub.home.reveal_tools ^= true;
                            cx.notify()
                        })),
                    )
                },
            )
            .when(self.visible_home_tool("/prs"), |d| {
                d.child(
                    side_item("go-pr", "PR Workbench", false)
                        .icon(Icon::new(Glyph::GitPullRequest))
                        .on_click(cx.listener(|s, _, w, cx| s.show_route(Route::Reviews, w, cx))),
                )
            })
            .when(self.visible_home_tool("/war-room"), |d| {
                d.child(
                    side_item("go-war", "War Room", false)
                        .icon(Icon::new(Glyph::Users))
                        .on_click(cx.listener(|s, _, w, cx| s.show_route(Route::War, w, cx))),
                )
            })
            .child(
                side_item("go-settings", "Settings", false)
                    .icon(Icon::new(Glyph::Settings))
                    .on_click(cx.listener(|s, _, w, cx| s.show_route(Route::Settings, w, cx))),
            )
            .child(
                side_item("go-saved", "Saved pages", false)
                    .icon(Icon::new(Glyph::Bookmark))
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.area = sidebar::Area::Saved;
                        cx.notify()
                    })),
            )
            .child(self.destination_links(None, cx))
            .child(muted("Apps").mt_5().mb_1());
        let apps = self.hub.rows("Apps", "apps");
        if apps.is_empty() {
            nav = nav.child(muted("No custom apps yet.").px_2())
        }
        nav = nav.children(apps.iter().enumerate().map(|(i, app)| {
            let slug = string(app, "slug");
            side_item(
                ("app", i),
                string(app, "name"),
                self.hub.home.app.as_ref() == Some(&slug),
            )
            .debug_selector(move || format!("home-app-{i}"))
            .tooltip(string(app, "description"))
            .on_click(cx.listener(move |ws, _, w, cx| ws.home_app(&slug, w, cx)))
        }));
        nav.child(muted("Spaces").mt_5().mb_1())
            .children(self.spaces.iter().enumerate().map(|(i, space)| {
                let id = space.id.clone();
                side_item(("home-space", i), space.name.clone(), false).on_click(
                    cx.listener(move |ws, _, w, cx| ws.show_spaces(Some(id.clone()), w, cx)),
                )
            }))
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
    pub(super) fn send_home(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.route() != Some(Route::Home) || self.client.is_none() || self.desktop.offline {
            return;
        }
        let home = &self.pages[self.nav.current()];
        let text = home.editor.read(cx).value().to_string();
        if home.pasting > 0 || text.trim().is_empty() {
            return;
        }
        let editor = home.editor.clone();
        let mut choice = home.options.clone();
        self.pages[self.nav.current()].options.files.clear();
        self.new_in_space(None, w, cx);
        let chat = &mut self.pages[self.nav.current()];
        chat.options.persona = choice.persona;
        chat.options.repo = choice.repo;
        chat.options.files = std::mem::take(&mut choice.files);
        chat.persona = self
            .personas
            .iter()
            .find(|p| Some(&p.id) == chat.options.persona.as_ref())
            .map(|p| p.name.clone());
        chat.editor
            .update(cx, |s, cx| s.set_value(text.clone(), w, cx));
        editor.update(cx, |s, cx| s.set_value("", w, cx));
        if let Some(session) = &mut chat.session {
            session.enqueue(crate::live::Intent::Send {
                text,
                options: Box::new(chat.options.clone()),
                edit: false,
            });
        }
        cx.notify();
    }
    fn home_prompt(&self, cx: &mut Cx) -> Div {
        let index = self.nav.current();
        let doc = &self.pages[index];
        let mut prompt = stack()
            .gap_2()
            .when(!doc.options.files.is_empty() || doc.pasting > 0, |v| {
                v.child(self.attachments(index, cx))
            })
            .when_some(doc.notice.clone(), |v, n| v.child(n));
        if !self.personas.is_empty() {
            let portraits = self.hub.rows("Personas", "personas");
            prompt = prompt.child(row().id("home-personas").overflow_x_scroll().children(
                self.personas.iter().enumerate().map(|(i, p)| {
                    let id = p.id.clone();
                    let picked = doc
                        .options
                        .persona
                        .as_ref()
                        .or(self.default_persona.as_ref())
                        == Some(&id);
                    let data = portraits
                        .iter()
                        .find(|v| v["id"] == id)
                        .unwrap_or(&Value::Null);
                    let working = self
                        .hub
                        .rows("Home", "active_runs")
                        .iter()
                        .any(|v| v["persona_name"] == p.name);
                    row()
                        .id(("home-persona", i))
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(p.name.clone())
                        .cursor_pointer()
                        .flex_shrink_0()
                        .rounded_lg()
                        .pr_3()
                        .hover(|s| s.bg(rgb(SURFACE)))
                        .when(picked, |v| v.bg(rgb(0x223854)))
                        .child(character::portrait(
                            i + 10000,
                            &p.name,
                            data,
                            if working {
                                ScCharacterState::Creating
                            } else {
                                ScCharacterState::Idle
                            },
                        ))
                        .child(p.name.clone())
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.pages[index].options.persona = (!picked).then(|| id.clone());
                            cx.notify()
                        }))
                }),
            ));
        }
        let owner = cx.weak_entity();
        let repos = self.repos.clone();
        let repo = doc
            .options
            .repo
            .as_deref()
            .map(|s| s.rsplit('/').next().unwrap_or(s))
            .unwrap_or("Repository");
        prompt.child(
            row()
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER))
                .rounded(px(23.))
                .px_3()
                .py_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .capture_action(cx.listener(
                            |ws, e: &gpui_component::input::Enter, w, cx| {
                                if e.shift {
                                    cx.propagate()
                                } else {
                                    ws.send_home(w, cx)
                                }
                            },
                        ))
                        .child(
                            Textarea::new(&doc.editor)
                                .on_paste(self.paste_handler(index, cx))
                                .appearance(false)
                                .bordered(false)
                                .aria_label("Ask Vesper")
                                .h(px(30.)),
                        ),
                )
                .when(!repos.is_empty(), |v| {
                    v.child(
                        button("home-repo", repo.chars().take(18).collect::<String>())
                            .dropdown_menu(move |mut menu, _, _| {
                                for (name, url) in std::iter::once(("No repository".into(), None))
                                    .chain(
                                        repos.iter().map(|r| (r.name.clone(), Some(r.url.clone()))),
                                    )
                                {
                                    let owner = owner.clone();
                                    menu = menu.item(PopupMenuItem::new(name).on_click(
                                        move |_, _, cx| {
                                            let _ = owner.update(cx, |s, cx| {
                                                s.pages[index].options.repo = url.clone();
                                                cx.notify()
                                            });
                                        },
                                    ))
                                }
                                menu.scrollable(true)
                            }),
                    )
                })
                .child(
                    button("home-send", "↑")
                        .primary()
                        .disabled(
                            self.client.is_none()
                                || self.desktop.offline
                                || doc.editor.read(cx).value().trim().is_empty(),
                        )
                        .on_click(cx.listener(|ws, _, w, cx| ws.send_home(w, cx))),
                ),
        )
    }
    fn home_link(
        &self,
        key: impl Into<ElementId>,
        title: String,
        detail: String,
        href: String,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let title_is_glance = href == "/mission";
        stack()
            .id(key)
            .w_full()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(rgb(0x2b2b2b))
            .child(label(title).truncate())
            .when(!detail.is_empty(), |v| {
                v.child(muted(detail).when(!title_is_glance, |v| v.truncate()))
            })
            .when(!href.is_empty(), |v| {
                v.cursor_pointer()
                    .tab_index(0)
                    .role(Role::Button)
                    .hover(|v| v.bg(rgb(0x353535)))
                    .on_click(cx.listener(move |s, _, w, cx| s.hub_open(&href, w, cx)))
            })
    }
    pub(super) fn home_feed(&self, slug: Option<&str>, cx: &mut Cx) -> Div {
        let mut feed = card().child(
            label(if slug.is_some() {
                "From this app"
            } else {
                "For you"
            })
            .text_size(px(15.)),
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
            let mut tile = stack()
                .gap_1()
                .rounded_lg()
                .p_2()
                .bg(rgb(BG))
                .child(row().child(muted(string(c, "source_label")).flex_1()).when(
                    c["dismissible"] == true && valid(&id),
                    |v| {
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
                    },
                ))
                .child(self.home_link(
                    ("card", i),
                    string(c, "title"),
                    string(c, "subtitle"),
                    string(c, "href"),
                    cx,
                ));
            if !field(c, "metric_value").is_empty() {
                tile = tile.child(
                    label(format!(
                        "{}  {}",
                        field(c, "metric_value"),
                        field(c, "metric_delta")
                    ))
                    .text_size(px(20.)),
                )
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
        let summary = self.hub.data("Home");
        let counts = &summary["counts"];
        let home = &self.hub.home;
        let g = &summary["greeting"];
        let container = stack().flex_1();
        let mut content = stack()
            .gap_4()
            .w_full()
            .max_w(px(1090.))
            .px(px(if width > 800. { 42. } else { 20. }))
            .py_5();
        {
            let kicker = field(g, "date_kicker");
            let headline = field(g, "headline");
            let mut top = row().child(
                muted(if kicker.is_empty() {
                    jiff::Zoned::now()
                        .strftime("%A, %B %d at %I:%M %p")
                        .to_string()
                        .to_uppercase()
                } else {
                    kicker.to_uppercase()
                })
                .truncate()
                .flex_1(),
            );
            for lens in ["all", "personal", "engineering"] {
                top = top.child(
                    button(lens, sh_ws_home_lens_label(lens.into()))
                        .when(home.lens == lens, |b| b.bg(rgb(0x233751)))
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.hub.home.lens = lens;
                            ws.hub.data.remove("Home");
                            ws.refresh_hub(w, cx);
                            cx.notify()
                        })),
                )
            }
            content = content
                .child(top)
                .child(
                    row()
                        .flex_wrap()
                        .child(
                            label(if headline.is_empty() {
                                "Welcome back.".to_owned()
                            } else {
                                headline.to_owned()
                            })
                            .text_size(px(29.)),
                        )
                        .child(muted(string(g, "tail")).text_size(px(18.))),
                )
                .child(self.home_prompt(cx));
            let runs = array(summary, "active_runs");
            let pushes = array(summary, "pending_pushes");
            if sh_ws_home_shows_engineering_hero(
                home.lens.into(),
                !runs.is_empty(),
                !pushes.is_empty(),
            ) {
                let mut live = card().child(label(format!(
                    "Right now    {} running    {} pending pushes",
                    runs.len(),
                    pushes.len()
                )));
                for (i, r) in runs.iter().chain(pushes).enumerate() {
                    live = live.child(self.home_link(
                        ("active", i),
                        string(r, "title"),
                        format!("{}  {}", field(r, "persona_name"), field(r, "branch")),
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
            let mut waiting = card().child(
                row()
                    .justify_between()
                    .child(label("Waiting for you").text_size(px(15.)))
                    .child(
                        button(
                            "home-mission",
                            if width < 805. {
                                "⌘0 →"
                            } else {
                                "Mission Control (⌘0) →"
                            },
                        )
                        .text_color(rgb(BLUE))
                        .on_click(cx.listener(|ws, _, w, cx| ws.show_route(Route::Mission, w, cx))),
                    ),
            );
            if !summary.is_null() {
                waiting = waiting.child(self.home_link(
                    "queue-link",
                    glance.title,
                    glance.detail,
                    "/mission".into(),
                    cx,
                ));
                if array(summary, "waiting_items").is_empty() && glance.is_clear {
                    waiting = waiting.child(
                        row()
                            .child(label("✓").text_color(rgb(GREEN)))
                            .child(muted("You’re all caught up."))
                            .py_1(),
                    )
                }
            } else {
                waiting = waiting.child(muted("Waiting for the Home summary…"))
            }
            for (i, item) in array(summary, "waiting_items").iter().enumerate() {
                let link = self.home_link(
                    ("waiting", i),
                    string(item, "title"),
                    string(item, "subtitle"),
                    string(item, "href"),
                    cx,
                );
                let id = string(item, "target_id");
                if item["action_kind"] == "complete_reminder" && valid(&id) {
                    waiting = waiting.child(row().child(link.flex_1()).child(
                        button(("done-waiting", i), "Done").on_click(cx.listener(
                            move |ws, _, w, cx| {
                                ws.hub_write(
                                    Method::PATCH,
                                    format!("calendar/reminders/{id}"),
                                    Some(json!({"completed":true})),
                                    w,
                                    cx,
                                )
                            },
                        )),
                    ));
                } else {
                    waiting = waiting.child(link)
                }
            }
            let mut today = card().child(row().child(label("Today").text_size(px(15.))).child(
                muted(format!(
                    "{} events · {} reminders",
                    array(summary, "today_events").len(),
                    array(summary, "today_reminders").len()
                )),
            ));
            if array(summary, "today_events").is_empty() {
                today = today.child(muted("No calendar events remaining today."))
            }
            for e in array(summary, "today_events") {
                let time = if e["all_day"] == true {
                    "All day".into()
                } else {
                    field(e, "start_at")
                        .parse::<jiff::Timestamp>()
                        .map(|t| {
                            t.to_zoned(jiff::tz::TimeZone::system())
                                .strftime("%H:%M")
                                .to_string()
                        })
                        .unwrap_or_default()
                };
                today = today.child(
                    row()
                        .child(muted(time))
                        .child(label(string(e, "title")).truncate())
                        .child(muted(string(e, "location")).truncate()),
                )
            }
            for (i, r) in array(summary, "today_reminders").iter().enumerate() {
                let id = string(r, "id");
                today = today.child(
                    row()
                        .child(
                            label(string(r, "title"))
                                .flex_1()
                                .truncate()
                                .when(r["overdue"] == true, |v| v.text_color(rgb(0xff9988))),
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
                            .child(label("Calendar").text_size(px(25.)))
                            .child(today),
                    ),
                );
            }
            let mut left = stack().gap_4().child(waiting).child(today);
            if home.lens != "personal" && !array(summary, "recent_coding_chats").is_empty() {
                left = left.child(
                    card().child(label("Recent coding chats")).children(
                        array(summary, "recent_coding_chats")
                            .iter()
                            .enumerate()
                            .map(|(i, r)| {
                                self.home_link(
                                    ("recent", i),
                                    string(r, "title"),
                                    string(r, "repo_label"),
                                    format!("/chat/{}", field(r, "chat_id")),
                                    cx,
                                )
                            }),
                    ),
                );
            }
            let right = self.home_feed(None, cx);
            content = content.child(if width >= 555. {
                row()
                    .items_start()
                    .gap_4()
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
                .child(div().flex().justify_center().child(content)),
        )
    }
}
