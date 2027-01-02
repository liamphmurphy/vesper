use super::*;
use crate::shell::proposals::push;
use crate::shell::style as hig;
use gpui_component::input::InputEvent;
use vesper_client_shell::workspace::mission_control::*;
mod data;
mod tray;
type Item = ShWsMissionQueueRow;
const LANES: [(&str, &str); 5] = [
    ("all", "All requests"),
    ("unblock", "Unblock agents"),
    ("review", "Reviews"),
    ("mail", "Mail triage"),
    ("later", "Later"),
];
pub(super) struct Mission {
    badge: usize,
    query: Entity<InputState>,
    steer: Entity<InputState>,
    target: Option<String>,
    queue: Option<ShWsMissionQueueResult>,
    fleet: Vec<ShWsMissionFleetItem>,
    lane: usize,
    inbox: Option<bool>,
    mail: &'static str,
    selected: usize,
    expanded: bool,
    requested: Option<String>,
    pub(super) scroll: ListState,
    pub(super) cleared: Value,
    tray: bool,
    updates: bool,
    tray_wisps: bool,
    rules: bool,
}
impl Hub {
    pub(super) fn review_current(&self, item: &Item, snapshot: &Value) -> bool {
        self.payload(item) == snapshot && !snapshot.is_null()
    }
}

impl Mission {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        let query = input("Filter", w, cx);
        cx.subscribe_in(&query, w, |ws, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                ws.rebuild_mission(cx);
                cx.notify()
            }
        })
        .detach();
        Self {
            badge: 0,
            query,
            steer: input("Steer this chat…", w, cx),
            target: None,
            queue: None,
            fleet: vec![],
            lane: 0,
            inbox: None,
            mail: "all",
            selected: 0,
            expanded: false,
            requested: None,
            scroll: ListState::new(0, ListAlignment::Top, px(240.)),
            cleared: Value::Null,
            tray: false,
            updates: false,
            tray_wisps: false,
            rules: false,
        }
    }
    fn items(&self) -> &[Item] {
        self.queue.as_ref().map_or(&[], |q| q.items.as_slice())
    }
}
impl Workspace {
    pub(super) fn update_badge(&mut self) {
        if self.hub.appearance.hide_badge {
            self.hub.mission.badge = 0;
            return;
        }
        self.hub.mission.badge = self
            .hub
            .rows("Inbox", "items")
            .iter()
            .filter(|r| r["read"] == false && r["resolved"] == false && r["needs_you"] == true)
            .count();
    }
    pub(in crate::shell) fn dock_requests(&self) -> Vec<(String, String)> {
        self.hub
            .rows("Inbox", "items")
            .iter()
            .filter(|v| v["needs_you"] == true && v["resolved"] != true && valid(field(v, "id")))
            .take(6)
            .map(|v| {
                (
                    string(v, "id"),
                    format!(
                        "Review · {}",
                        field(v, "title").chars().take(60).collect::<String>()
                    ),
                )
            })
            .collect()
    }
    pub(in crate::shell) fn open_waiting_item(&mut self, item: &str, w: &mut Window, cx: &mut Cx) {
        self.show_route(Route::Mission, w, cx);
        self.choose_lane(0, None, w, cx);
        self.hub.mission.requested = Some(item.to_owned());
        self.rebuild_mission(cx);
        cx.notify()
    }
    pub(super) fn rebuild_mission(&mut self, cx: &mut Cx) {
        if self.route() != Some(Route::Mission) {
            return;
        }
        let m = &self.hub.mission;
        let old = m.items().get(m.selected).map(|r| &r.id);
        let filter = if m.inbox.is_some() {
            "inbox"
        } else if m.lane == 3 {
            "mail"
        } else {
            "all"
        };
        let mut q = self.hub.queue(
            filter,
            (m.lane != 0).then_some(LANES[m.lane].0),
            m.mail,
            m.query.read(cx).value().to_string(),
        );
        if let Some(needs) = m.inbox {
            q.items.retain(|it| (it.lane == "unblock") == needs)
        }
        let ix = q
            .items
            .iter()
            .position(|r| Some(&r.id) == old)
            .unwrap_or_else(|| m.selected.min(q.items.len().saturating_sub(1)));
        let wanted = m
            .requested
            .as_ref()
            .and_then(|id| q.items.iter().position(|r| r.id == *id));
        let ix = wanted.unwrap_or(ix);
        if m.scroll.item_count() != q.items.len() {
            m.scroll.reset(q.items.len());
            m.scroll.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        }
        if let Some(ix) = wanted {
            if self.hub.pending.is_empty() {
                self.hub.mission.requested = None;
            }
            self.hub.mission.expanded = true;
            self.hub.mission.scroll.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        } else if self.hub.pending.is_empty() && self.hub.mission.requested.take().is_some() {
            self.hub.notice = Some("That item is no longer in the queue.".into());
        }
        self.hub.mission.fleet = self.hub.fleet();
        self.hub.mission.selected = ix;
        self.hub.mission.queue = Some(q);
    }
    pub(super) fn choose_lane(
        &mut self,
        lane: usize,
        inbox: Option<bool>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.hub.wisps.feed = false;
        let m = &mut self.hub.mission;
        m.rules = false;
        m.lane = lane;
        m.inbox = inbox;
        m.mail = "all";
        m.expanded = false;
        m.requested = None;
        m.selected = 0;
        m.query.update(cx, |s, cx| s.set_value("", w, cx));
        m.scroll.scroll_to(ListOffset::default());
        self.hub.confirmation = None;
        self.rebuild_mission(cx);
        w.focus(&self.focus, cx);
        cx.notify();
    }
    pub(super) fn mission_cleared(&mut self, res: Value) {
        let cleared = crate::shell::style::count(n(&res, "cleared_total"), "item", "items");
        self.hub.notice = Some(format!("Cleared {cleared}"));
        self.hub.mission.cleared = res;
    }
    pub(super) fn mission_side(&self, cx: &mut Cx) -> Div {
        let m = &self.hub.mission;
        let counts = m
            .queue
            .as_ref()
            .map(|q| {
                let l = &q.counts.lanes;
                [q.counts.all, l.unblock, l.review, l.mail, l.later]
            })
            .unwrap_or_default();
        stack()
            .child(sidebar_group("Queue").mt_1())
            .children(LANES.iter().enumerate().map(|(i, (_, name))| {
                Button::new(("lane", i))
                    .small()
                    .ghost()
                    .w_full()
                    .h_auto()
                    .min_h(rems(2.0625))
                    .py(px(4.))
                    .px(px(6.))
                    .rounded(px(7.))
                    .accessibility_label(*name)
                    .when(
                        m.lane == i && m.inbox.is_none() && !m.rules && !self.hub.wisps.feed,
                        |b| b.bg(rgb(hig::SELECTED)).text_color(rgb(BLUE)),
                    )
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(5.))
                            .child(hig::icon(
                                [
                                    Glyph::Inbox,
                                    Glyph::CircleAlert,
                                    Glyph::GitPullRequest,
                                    Glyph::Mail,
                                    Glyph::Clock,
                                ][i],
                                [BLUE, hig::ORANGE, BLUE, hig::GREEN, MUTED][i],
                                15.,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(rems(13. / 16.))
                                    .child(*name),
                            )
                            .when(counts[i] > 0, |v| {
                                v.child(
                                    muted(counts[i].to_string())
                                        .flex_none()
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_lane(i, None, w, cx)))
            }))
            .child(sidebar_group("Activity").mt_2())
            .child(
                side_item("mission-wisps", "Tasks", self.hub.wisps.feed)
                    .on_click(cx.listener(|s, _, w, cx| s.open_wisp_feed(None, w, cx))),
            )
            .child(
                side_item(
                    "mission-updates",
                    "Updates",
                    m.inbox == Some(false) && !self.hub.wisps.feed,
                )
                .on_click(cx.listener(|s, _, w, cx| s.choose_lane(0, Some(false), w, cx))),
            )
            .child(
                side_item("mail-rules", "Mail rules", m.rules)
                    .icon(Icon::new(Glyph::Inbox))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.hub.wisps.feed = false;
                        s.hub.mission.rules = true;
                        cx.notify()
                    })),
            )
            .child(sidebar_group("Inbox"))
            .children(
                [(true, "Needs you"), (false, "Updates")]
                    .into_iter()
                    .map(|(flag, name)| {
                        side_item(name, name, m.inbox == Some(flag)).on_click(
                            cx.listener(move |s, _, w, cx| s.choose_lane(0, Some(flag), w, cx)),
                        )
                    }),
            )
            .when(m.lane == 3, |v| {
                v.child(sidebar_group("Mail")).children(
                    [
                        ("all", "All"),
                        ("moved", "Moved"),
                        ("kept", "Kept"),
                        ("dryRun", "Dry run"),
                        ("undone", "Undone"),
                    ]
                    .into_iter()
                    .map(|(key, title)| {
                        side_item(title, title, m.mail == key).on_click(cx.listener(
                            move |s, _, _, cx| {
                                s.hub.mission.mail = key;
                                s.rebuild_mission(cx);
                                cx.notify()
                            },
                        ))
                    }),
                )
            })
    }
    pub(super) fn mission_do(&mut self, item: &Item, action: &str, w: &mut Window, cx: &mut Cx) {
        if self.hub.busy || self.hub.confirmation.is_some() {
            return;
        }
        let id = &item.payload_id;
        let value = self.hub.payload(item);
        match action {
            "enter" => {
                let chat = field(value, "chat_id");
                if valid(chat) {
                    let path = format!("/chat/{chat}");
                    let target = item
                        .open_href
                        .as_deref()
                        .filter(|href| href.split('?').next() == Some(path.as_str()))
                        .unwrap_or(&path);
                    self.hub_open(target, w, cx)
                } else if let Some(href) = &item.open_href {
                    self.hub_open(href, w, cx)
                }
            }
            "a" | "d" | "always" => {
                if let Some((path, mut body)) = self.hub.decision(item, action != "d") {
                    if action == "always" && item.payload_kind != "pushRequest" {
                        return;
                    }
                    let snapshot = value.clone();
                    let verb = if action == "d" {
                        "Decline"
                    } else if item.payload_kind == "pushRequest" {
                        "Push"
                    } else {
                        "Approve"
                    };
                    let title = if item.payload_kind == "pushRequest" {
                        let choice = match action {
                            "a" => "push",
                            "always" => "always",
                            _ => "deny",
                        };
                        let Some(summary) = push::review(value, choice) else {
                            return;
                        };
                        body = Some(json!({"decision":choice}));
                        summary
                    } else if item.payload_kind == "knowledgeReview"
                        && data::pending(value).count() > 0
                    {
                        format!(
                            "{verb} all {} pending changes to “{}”?",
                            data::pending(value).count(),
                            item.title
                        )
                    } else {
                        format!("{verb} “{}”?  {}", item.title, item.subtitle)
                    };
                    self.ask(title, Method::POST, path, body, cx);
                    if let Some(c) = &mut self.hub.confirmation {
                        c.reviewed = Some((item.clone(), snapshot));
                    }
                }
            }
            "e" if item.payload_kind == "inbox" => self.hub_write(
                Method::POST,
                "inbox/read".into(),
                Some(json!({"id":id})),
                w,
                cx,
            ),
            "e" if item.payload_kind == "followup" && valid(id) => self.hub_write(
                Method::PATCH,
                format!("mail/followups/{id}"),
                Some(json!({"status":"dismissed"})),
                w,
                cx,
            ),
            "u" | "pin" if item.can_undo && valid(id) => self.ask(
                format!(
                    "Undo the mail move for “{}”{}?",
                    item.title,
                    if action == "pin" {
                        " and always keep this sender"
                    } else {
                        ""
                    }
                ),
                Method::POST,
                format!("mail/triage-log/{id}/undo"),
                Some(json!({"pin_sender":action=="pin"})),
                cx,
            ),
            _ => {}
        }
    }
    pub(in crate::shell) fn mission_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Cx) {
        if self.hub.wisps.feed {
            return;
        }
        let compact = self.pane_width < 830. * self.interface_scale;
        let m = &mut self.hub.mission;
        let key = e.keystroke.key.as_str();
        if key == "escape" {
            w.focus(&self.focus, cx);
            self.hub.confirmation = None;
            m.target = None;
            m.expanded = false;
            cx.notify();
            return;
        }
        if m.rules
            || self.searching
            || self.account.showing
            || e.keystroke.modifiers != Modifiers::default()
            || m.query.read(cx).focus_handle(cx).is_focused(w)
            || m.steer.read(cx).focus_handle(cx).is_focused(w)
        {
            return;
        }
        match key {
            "/" => m.query.update(cx, |s, cx| s.focus(w, cx)),
            "1" | "2" | "3" | "4" | "5" => {
                self.choose_lane((key.as_bytes()[0] - b'1') as usize, None, w, cx)
            }
            "j" | "down" | "k" | "up" if !m.items().is_empty() => {
                m.selected = m
                    .selected
                    .saturating_add_signed(if matches!(key, "j" | "down") { 1 } else { -1 })
                    .min(m.items().len().saturating_sub(1));
                m.scroll.scroll_to_reveal_item(m.selected);
            }
            "enter" if compact && !m.expanded => m.expanded = true,
            "enter" | "a" | "d" | "u" | "e" | "r" => {
                let key = if key == "r" { "always" } else { key };
                if let Some(item) = m.items().get(m.selected).cloned() {
                    self.mission_do(&item, key, w, cx)
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify()
    }
    fn fleet_card(&self, i: usize, item: &ShWsMissionFleetItem, cx: &mut Cx) -> Div {
        let id = item.source_id.clone();
        let chat = item.kind == "chat";
        let href = if chat {
            item.href.clone()
        } else {
            format!("/workflows/runs/{id}")
        };
        let title = item.title.clone();
        row()
            .rounded_lg()
            .bg(rgb(SURFACE))
            .px_3()
            .py_2()
            .flex_shrink_0()
            .child(
                stack()
                    .w(px(190.))
                    .id(("fleet", i))
                    .cursor_pointer()
                    .child(label(title.clone()).truncate())
                    .child(muted(format!("{} · {}", item.status_label, item.subtitle)).truncate())
                    .on_click(cx.listener(move |ws, _, w, cx| ws.hub_open(&href, w, cx))),
            )
            .when(chat && valid(&id), |v| {
                let id = id.clone();
                v.child(
                    button(("steer", i), "Steer").on_click(cx.listener(move |ws, _, w, cx| {
                        let m = &mut ws.hub.mission;
                        m.target = Some(id.clone());
                        m.steer.update(cx, |s, cx| {
                            s.set_value("", w, cx);
                            s.focus(w, cx)
                        });
                        cx.notify()
                    })),
                )
            })
            .when(valid(&id), |v| {
                v.child(
                    button(("stop", i), "Stop").on_click(cx.listener(move |s, _, _, cx| {
                        let path = if chat {
                            format!("chats/{id}/cancel")
                        } else {
                            format!("workflow-runs/{id}/stop")
                        };
                        s.ask(format!("Stop “{title}”?"), Method::POST, path, None, cx)
                    })),
                )
            })
    }
    fn mission_row(&self, i: usize, cx: &mut Cx) -> Div {
        let m = &self.hub.mission;
        let Some(item) = m.items().get(i) else {
            return div();
        };
        let (glyph, tone) = match item.lane.as_str() {
            "unblock" => (Glyph::CircleAlert, hig::ORANGE),
            "mail" => (Glyph::Mail, GREEN),
            "review" => (Glyph::GitPullRequest, BLUE),
            _ => (Glyph::Inbox, hig::VIOLET),
        };
        let details = stack()
            .flex_1()
            .gap_1()
            .child(muted(format!(
                "{}  ·  {}   {}",
                item.lane.to_uppercase(),
                item.kind_label,
                item.scope
            )))
            .child(label(item.title.clone()).text_size(rems(14. / 16.)))
            .child(muted(item.subtitle.clone()));
        let block = row()
            .child(hig::tile(glyph, tone, 32.))
            .child(details)
            .child(hig::icon(
                Glyph::ChevronRight,
                if i == m.selected { BLUE } else { MUTED },
                15.,
            ));
        div().px_4().py(px(5.)).child(
            block
                .id(("queue-item", i))
                .role(Role::Button)
                .tab_index(0)
                .aria_label(format!("Review {}", item.title))
                .border_1()
                .border_color(rgb(if i == m.selected { BLUE } else { BORDER }))
                .focus_visible(row_focus)
                .w_full()
                .px_3()
                .py_2()
                .rounded_lg()
                .bg(rgb(if m.selected == i {
                    hig::SELECTED
                } else {
                    SURFACE
                }))
                .cursor_pointer()
                .hover(|v| v.bg(rgb(hig::HOVER)))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.hub.mission.selected = i;
                    s.hub.mission.expanded = true;
                    w.focus(&s.focus, cx);
                    cx.notify()
                })),
        )
    }
    fn mission_detail(&self, item: &Item, i: usize, _width: f32, cx: &mut Cx) -> Div {
        let mut actions = row().flex_wrap().gap_1();
        for (key, caption, visible) in [
            ("a", "Approve", self.hub.decision(item, true).is_some()),
            (
                "always",
                "Always for repository… (R)",
                item.payload_kind == "pushRequest" && push::can_remember(self.hub.payload(item)),
            ),
            ("d", "Deny", self.hub.decision(item, false).is_some()),
            ("u", "Undo", item.can_undo),
            ("pin", "Undo & pin", item.can_undo),
            (
                "e",
                "Done",
                matches!(item.payload_kind.as_str(), "inbox" | "followup"),
            ),
            (
                "enter",
                "Open",
                item.open_href.is_some() && item.payload_kind != "followup"
                    || valid(field(self.hub.payload(item), "chat_id")),
            ),
        ] {
            if visible {
                let it = item.clone();
                let count = data::pending(self.hub.payload(item)).count();
                let caption = match (item.payload_kind.as_str(), key) {
                    ("pushRequest", "a") => "Push once…".into(),
                    ("knowledgeReview", "a" | "d") if count > 0 => {
                        format!("{caption} all {count}…")
                    }
                    _ => caption.to_owned(),
                };
                actions = actions.child(
                    button((key, i), caption)
                        .disabled(self.hub.busy)
                        .when(key == "a", |b| b.primary())
                        .on_click(cx.listener(move |s, _, w, cx| s.mission_do(&it, key, w, cx))),
                );
            }
        }
        let payload = self.hub.payload(item);
        let actor = ["persona_name", "requester", "author", "sender"]
            .iter()
            .map(|k| field(payload, k))
            .find(|s| !s.is_empty());
        let target = ["repo", "branch", "target", "host_name"]
            .iter()
            .map(|k| field(payload, k))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let mut detail = stack()
            .gap_2()
            .p_3()
            .flex_none()
            .bg(rgb(SURFACE))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                row()
                    .flex_wrap()
                    .child(hig::badge(item.kind_label.clone(), BLUE, Glyph::Inbox))
                    .when_some(actor, |v, name| v.child(label(name.to_owned())))
                    .child(muted(item.scope.clone())),
            )
            .child(label(item.title.clone()).text_size(rems(15. / 16.)));
        if item.payload_kind == "pushRequest" {
            detail = detail.child(push::details(payload, &[]));
        } else {
            if !target.is_empty() {
                detail = detail.child(muted(target));
            }
            if !item.subtitle.is_empty() {
                detail = detail.child(muted(item.subtitle.clone()));
            }
        }
        if item.payload_kind == "knowledgeReview" && !array(payload, "changes").is_empty() {
            let mut changes = stack().flex_none().gap_2();
            for (ordinal, c) in array(payload, "changes").iter().enumerate() {
                let index = c["index"].as_i64().unwrap_or(ordinal as i64);
                let mut diff = card()
                    .child(label(format!(
                        "Change {} · {}",
                        index + 1,
                        field(c, "state")
                    )))
                    .child(muted("Before"))
                    .child(field(c, "before").to_owned())
                    .child(muted("After"))
                    .child(field(c, "after").to_owned());
                if c["state"] == "pending"
                    && valid(&item.payload_id)
                    && valid(field(payload, "page_id"))
                {
                    let mut controls = row();
                    for (yes, verb) in [(true, "Accept"), (false, "Decline")] {
                        let it = item.clone();
                        let snapshot = payload.clone();
                        controls = controls.child(
                            button((verb, ordinal), verb)
                                .disabled(self.hub.busy)
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    if !ws.hub.review_current(&it, &snapshot)
                                        || ws.hub.confirmation.is_some()
                                    {
                                        return;
                                    }
                                    let Some((path, _)) = ws.hub.decision(&it, yes) else {
                                        return;
                                    };
                                    ws.ask(
                                        format!("{verb} change {} to “{}”?", index + 1, it.title),
                                        Method::POST,
                                        path,
                                        Some(json!({"decisions":[{"index":index,"accept":yes}]})),
                                        cx,
                                    );
                                    if let Some(c) = &mut ws.hub.confirmation {
                                        c.reviewed = Some((it.clone(), snapshot.clone()));
                                    }
                                })),
                        );
                    }
                    diff = diff.child(controls);
                }
                changes = changes.child(diff);
            }
            detail = detail.child(changes);
        }
        stack()
            .flex_1()
            .child(
                div()
                    .id(("mission-detail", i))
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(detail),
            )
            .child(
                actions
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(BORDER)),
            )
    }
    pub(super) fn mission_screen(&self, width: f32, cx: &mut Cx) -> Div {
        if self.hub.wisps.feed {
            return self.wisp_feed(width, cx);
        }
        let compact = width < 830. * self.interface_scale;
        let m = &self.hub.mission;
        if m.rules {
            return self.rules_screen(cx);
        }
        let headline = m.queue.as_ref().map(|q| {
            sh_ws_mission_headline(
                q.counts.lanes.clone(),
                jiff::Timestamp::now().as_second() as f64,
            )
        });
        let mut root = stack().flex_1();
        let clearable = m.items().iter().any(|i| i.payload_kind != "followup");
        let head = if m.inbox.is_some() {
            if m.inbox == Some(true) {
                "Needs you"
            } else {
                "Updates"
            }
        } else if m.lane > 0 {
            LANES[m.lane].1
        } else {
            headline
                .as_ref()
                .map_or("Mission Control", |h| h.title.as_str())
        };
        root = root.child(
            row()
                .px_4()
                .min_h(px(52.))
                .py(px(4.))
                .flex_wrap()
                .flex_shrink_0()
                .border_b_1()
                .border_color(rgb(BORDER))
                .child(label(head.to_owned()).text_size(rems(1.25)))
                .child(
                    muted(if width > 810. {
                        headline
                            .as_ref()
                            .map_or_else(String::new, |h| h.detail.clone())
                    } else {
                        String::new()
                    })
                    .flex_1()
                    .truncate(),
                )
                .when(clearable, |v| {
                    v.child(
                        button("clear-all", "Clear visible…")
                            .tooltip("Review clearable items in this filter")
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some((text, body)) = s.hub.plan(s.hub.mission.items()) {
                                    s.ask(
                                        text,
                                        Method::POST,
                                        "mission/clear".into(),
                                        Some(body),
                                        cx,
                                    )
                                } else {
                                    s.hub.notice = Some(
                                    "No clearable items or too many selected. Narrow the filter."
                                        .into(),
                                );
                                    cx.notify()
                                }
                            })),
                    )
                })
                .child(
                    div().w(px(if width < 700. { 128. } else { 210. })).child(
                        Input::new(&m.query)
                            .small()
                            .aria_label("Filter Mission Control"),
                    ),
                )
                .child(
                    Button::new("refresh-queue")
                        .ghost()
                        .small()
                        .icon(hig::icon(Glyph::RefreshCw, MUTED, 14.))
                        .tooltip("Refresh")
                        .accessibility_label("Refresh Mission Control")
                        .on_click(cx.listener(|s, _, w, cx| s.refresh_hub(w, cx))),
                ),
        );
        for (name, key, path) in [
            ("Restore inbox", "inbox_cleared_ids", "inbox/unread-all"),
            (
                "Restore mail",
                "mail_triage_cleared_ids",
                "mail/triage-log/restore",
            ),
        ] {
            if !array(&m.cleared, key).is_empty() {
                root = root.child(
                    button(name, name).on_click(cx.listener(move |ws, _, w, cx| {
                        let ids = ws.hub.mission.cleared[key].clone();
                        ws.hub_write(Method::POST, path.into(), Some(json!({"ids":ids})), w, cx)
                    })),
                )
            }
        }
        if !m.fleet.is_empty() {
            root = root.child(
                row()
                    .flex_shrink_0()
                    .p_3()
                    .id("fleet")
                    .overflow_x_scroll()
                    .children(
                        m.fleet
                            .iter()
                            .enumerate()
                            .map(|(i, it)| self.fleet_card(i, it, cx)),
                    ),
            );
        }
        if let Some(id) = m.target.clone() {
            let title = m
                .fleet
                .iter()
                .find(|r| r.source_id == id)
                .map(|r| r.title.clone())
                .unwrap_or_default();
            root = root.child(
                row()
                    .px_4()
                    .child(label(title).truncate())
                    .child(Input::new(&m.steer))
                    .child(button("send-steer", "Send").on_click(cx.listener(
                        move |s, _, w, cx| {
                            let body = s.hub.mission.steer.read(cx).value().to_string();
                            if !body.trim().is_empty()
                                && s.hub.mission.fleet.iter().any(|r| r.source_id == id)
                            {
                                s.hub.mission.target = None;
                                s.hub_write(
                                    Method::POST,
                                    format!("chats/{id}/steer"),
                                    Some(json!({"body":body})),
                                    w,
                                    cx,
                                )
                            }
                        },
                    )))
                    .child(
                        button("stop-steer", "Cancel").on_click(cx.listener(|s, _, _, cx| {
                            s.hub.mission.target = None;
                            cx.notify()
                        })),
                    ),
            );
        }
        if m.items().is_empty() {
            let empty = if !self.hub.pending.is_empty() {
                "Loading…"
            } else if self
                .hub
                .failed
                .iter()
                .any(|k| !matches!(*k, "Apps" | "Personas" | "Home" | "App"))
            {
                "Some sources are unavailable"
            } else if m.lane == 0 && m.query.read(cx).value().is_empty() {
                "All clear"
            } else {
                "No matches"
            };
            root = root.child(
                stack()
                    .items_center()
                    .justify_center()
                    .flex_1()
                    .gap_2()
                    .child(match empty {
                        "All clear" => hig::tile(Glyph::CircleCheck, GREEN, 42.),
                        "Loading…" => hig::tile(Glyph::Clock, MUTED, 42.),
                        "No matches" => hig::tile(Glyph::Search, MUTED, 42.),
                        _ => hig::tile(Glyph::CircleAlert, hig::ORANGE, 42.),
                    })
                    .child(label(empty))
                    .child(muted("No matching approvals, reviews, mail or follow-ups.")),
            );
        } else {
            let owner = cx.entity();
            let list = list(m.scroll.clone(), move |i, _, cx| {
                owner.update(cx, |s, cx| s.mission_row(i, cx).into_any_element())
            })
            .flex_1()
            .min_h_0()
            .min_w_0();
            let mut split = div()
                .flex()
                .flex_1()
                .min_h_0()
                .when(compact, |v| v.flex_col())
                .when(!compact || !m.expanded, |v| v.child(list));
            if compact && m.expanded {
                split = split.child(row().px_3().py_1().child(
                    button("back-queue", "‹ Back to queue").on_click(cx.listener(|s, _, _, cx| {
                        let m = &mut s.hub.mission;
                        m.expanded = false;
                        m.scroll.scroll_to_reveal_item(m.selected);
                        cx.notify()
                    })),
                ));
            }
            if let Some(item) = m.items().get(m.selected).filter(|_| !compact || m.expanded) {
                split = split.child(
                    stack()
                        .when(!compact, |v| {
                            v.w(relative(0.46)).border_l_1().border_color(rgb(BORDER))
                        })
                        .when(compact && !m.expanded, |v| {
                            v.h(relative(0.53)).flex_shrink_0()
                        })
                        .when(compact && m.expanded, |v| v.flex_1().min_h_0())
                        .bg(rgb(SURFACE))
                        .child(self.mission_detail(item, m.selected, width, cx)),
                );
            }
            root = root.child(split);
        }
        if compact {
            return root.child(row().px_2().child(button("queue-help","Keyboard shortcuts").on_click(cx.listener(|s,_,w,cx|{
                s.show_sheet(Sheet::new("Keyboard shortcuts","J / K   Move\nEnter   Review or open\nEscape   Back to queue\nA   Approve    D   Deny\nE   Done    U   Undo\n/   Filter    1–5   Lists").on_cancel("Close",|_,_,_|{}),w,cx)
            }))));
        }
        root.child(
            row()
                .flex_wrap()
                .flex_shrink_0()
                .gap_x_3()
                .gap_y_1()
                .border_t_1()
                .border_color(rgb(BORDER))
                .px_4()
                .py_2()
                .children(
                    [
                        "J K  move",
                        "A  approve",
                        "D  deny",
                        "E  done",
                        "U  undo",
                        "↵  open",
                        "/  filter",
                        "1–5  lists",
                    ]
                    .into_iter()
                    .map(|hint| muted(hint).flex_none()),
                ),
        )
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use gpui_component::Root;

    #[gpui::test]
    fn home_lens_and_selection_survive_a_queue_larger_than_the_home_sample(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        cx.update(install_menu);
        let _handle=cx.open_window(size(px(760.),px(720.)),|w,cx|{
            let ws=cx.new(|cx|{
                let mut s=Workspace::new(w,cx);
                s.show_route(Route::Home,w,cx);
                s.hub.home.lens="engineering";
                let home=s.nav.current();
                s.pages[home].editor.update(cx,|v,cx|v.set_value("Unsent draft",w,cx));
                let items=(0..15).map(|i|json!({"id":format!("approval:{i}"),"title":format!("Request {i}"),"kind":"approval","needs_you":true,"resolved":false,"read":false})).collect::<Vec<_>>();
                s.hub.data.insert("Inbox",json!({"items":items}));
                s.open_waiting_item("inbox:approval:12",w,cx);
                let m=&s.hub.mission;
                assert_eq!(m.items().len(),15);
                assert_eq!(m.items()[m.selected].id,"inbox:approval:12");
                assert!(m.expanded);
                s.hub.data.get_mut("Inbox").unwrap()["items"][12]["resolved"]=json!(true);
                s.rebuild_mission(cx);
                assert_eq!(s.hub.mission.items().len(),14);
                s.show_route(Route::Home,w,cx);
                assert_eq!(s.hub.home.lens,"engineering");
                assert_eq!(s.pages[home].editor.read(cx).value().as_ref(),"Unsent draft");
                s
            });
            Root::new(ws,w,cx)
        });
    }

    #[gpui::test]
    fn lane_shortcuts_and_bulk_clear_use_only_visible_open_items(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(install_menu);
        let mut view = None;
        let window = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        view.update(cx,|s,_|{
            s.hub.data.insert("Inbox",json!({"items":[
                {"id":"approval:one","title":"First","kind":"approval","needs_you":true,"read":false,"resolved":false},
                {"id":"approval:two","title":"Read","kind":"approval","needs_you":true,"read":true,"resolved":false},
                {"id":"merged:pr","title":"Update","kind":"merged","needs_you":false,"resolved":false,"read":false}
            ]}));
            s.hub.data.insert("Pushes",json!({"requests":[{"id":"push-one","state":"pending","gate_report":{"status":"failed"}}]}));
            s.hub.data.insert("Reviews",json!({"reviews":[{"id":"v","page_id":"page","changes":[{"index":3,"state":"pending"},{"index":1,"state":"accepted"}]}]}));
            s.update_badge();assert_eq!(s.hub.mission.badge,1);
        });
        cx.simulate_keystrokes(window.into(), "secondary-0 2");
        view.update(cx,|ws,_|{
            let hub=&ws.hub;
            let items=hub.mission.items();
            assert_eq!(items.len(),2);
            let (_,plan)=hub.plan(items).unwrap();
            assert_eq!(plan,json!({"scope":"all","inbox_ids":["approval:one"],"push_request_ids":["push-one"],"knowledge_review_ids":[],"mail_triage_ids":[]}));
            let push=items.iter().find(|it|it.payload_kind=="pushRequest").unwrap();
            assert!(hub.decision(push,true).is_none());
            assert!(hub.decision(push,false).is_some());
        });
        cx.simulate_keystrokes(window.into(), "3 a");
        view.update(cx, |ws, _| {
            let action = ws
                .hub
                .confirmation
                .as_ref()
                .expect("decision requires confirmation");
            assert_eq!(action.path, "knowledge/pages/page/reviews/v/resolve");
            assert_eq!(
                action.body,
                Some(json!({"decisions":[{"index":3,"accept":true}]}))
            );
            assert!(!ws.hub.busy);
        });
        cx.simulate_keystrokes(window.into(), "escape secondary-[");
        assert_eq!(cx.read(|cx| view.read(cx).nav.current()), 0);
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn changed_push_stops_before_decision(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_component::init);
    let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sent2 = sent.clone();
    let handle=cx.open_window(size(px(1100.),px(850.)),|w,cx|{
 let client=crate::live::documents_fixture_result(cx,move|method,path,_|{
 sent2.borrow_mut().push(format!("{method:?} {path}"));
 Ok(json!({"requests":[{"id":"p","state":"pending","head_sha":"222"}]}))
 },|_|vec![]);
 let ws=cx.new(|cx|Workspace::new(w,cx));
 ws.update(cx,|s,cx|{
 s.show_route(Route::Mission,w,cx);s.client=Some(client);
 s.hub.data.insert("Pushes",json!({"requests":[{"id":"p","state":"pending","head_sha":"111","repository":"example/project","branch":"sample","title":"Prompt"}]}));
 s.rebuild_mission(cx);
 let item=s.hub.mission.items().iter().find(|it|it.payload_kind=="pushRequest").unwrap().clone();
 s.mission_do(&item,"a",w,cx);
 assert!(s.hub.confirmation.is_some());
 });
 gpui_component::Root::new(ws,w,cx)
 });
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let b = ui.debug_bounds("hub-Push once").unwrap();
    ui.simulate_click(b.center(), Default::default());
    ui.run_until_parked();
    assert_eq!(
        sent.borrow().as_slice(),
        ["GET /api/v1/mission/push-requests"]
    );
}
