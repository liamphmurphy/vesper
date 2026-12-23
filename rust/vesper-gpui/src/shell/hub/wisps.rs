use super::*;
#[cfg(test)]
mod tests;
mod view;

const SETTINGS: &str = "Wisp settings";
pub(super) const LIST: &str = "Wisp list";

pub(super) struct Wisps {
    pub(super) feed: bool,
    compact_detail: bool,
    chats: bool,
    selected: Option<String>,
    detail: Value,
    detail_failed: bool,
    detail_loading: bool,
    detail_serial: u64,
    list_dirty: bool,
    drafts: HashMap<String, Entity<InputState>>,
    steering: Option<String>,
    writing: Option<String>,
    error: Option<(String, &'static str)>,
    scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    row_focus: FocusHandle,
    detail_focus: FocusHandle,
}

impl Wisps {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            feed: false,
            compact_detail: false,
            chats: false,
            selected: None,
            detail: Value::Null,
            detail_failed: false,
            detail_loading: false,
            detail_serial: 0,
            list_dirty: false,
            drafts: HashMap::new(),
            steering: None,
            writing: None,
            error: None,
            scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            row_focus: cx.focus_handle(),
            detail_focus: cx.focus_handle(),
        }
    }
}

fn is_thread(wisp: &Value) -> bool {
    matches!(field(wisp, "surface"), "" | "wisp") && valid(field(wisp, "chat_id"))
}

pub(super) fn title(wisp: &Value) -> &str {
    wisp["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Wisp")
}

pub(super) fn needs_you(wisp: &Value) -> bool {
    matches!(
        field(wisp, "status"),
        "paused_needs_you" | "awaiting_approval"
    )
}

fn finished(wisp: &Value) -> bool {
    matches!(field(wisp, "status"), "done" | "stopped" | "failed")
}

pub(super) fn status(wisp: &Value) -> &'static str {
    match field(wisp, "status") {
        "paused_needs_you" if wisp["last_verdict"] == "blocked" => "Blocked",
        "waiting_wake" => "Watching",
        "running_worker" => "Running",
        "verifying" => "Verifying",
        "countdown_next" => "Waiting",
        "paused_user" => "Asleep",
        "paused_needs_you" | "awaiting_approval" => "Needs you",
        "stopping" => "Stopping",
        "stopped" => "Stopped",
        "done" => "Done",
        "failed" => "Failed",
        _ => "Status unavailable",
    }
}

fn verdict(value: &str) -> Option<&'static str> {
    match value {
        "quiet" => Some("Quiet"),
        "notify" => Some("Update"),
        "needs_you" => Some("Needs you"),
        "done" => Some("Done"),
        "blocked" => Some("Blocked"),
        _ => None,
    }
}

fn local_time(text: &str) -> Option<String> {
    let instant = text.parse::<jiff::Timestamp>().ok()?;
    Some(
        instant
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime("%b %-d, %-I:%M %p")
            .to_string(),
    )
}

fn next_wake(wisp: &Value, detail: &Value) -> Option<String> {
    if field(wisp, "status") != "waiting_wake" {
        return None;
    }
    let next = wisp["next_wake_at"]
        .as_str()
        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
        .or_else(|| {
            array(detail, "wake_sources")
                .iter()
                .filter(|s| s["enabled"] == true)
                .filter_map(|s| field(s, "next_wake_at").parse::<jiff::Timestamp>().ok())
                .min()
        })?;
    local_time(&next.to_string())
}

#[derive(Clone, Copy)]
enum WispAction {
    Sleep,
    Wake,
    Steer,
}

impl WispAction {
    fn request(self, wisp: &Value, enabled: bool, note: &str) -> Option<(String, Option<Value>)> {
        let id = field(wisp, "id");
        if !valid(id) || finished(wisp) {
            return None;
        }
        let standing = field(wisp, "lifetime") == "standing";
        let status = field(wisp, "status");
        let (action, body) = match self {
            Self::Sleep
                if standing
                    && matches!(
                        status,
                        "waiting_wake" | "running_worker" | "verifying" | "countdown_next"
                    ) =>
            {
                ("sleep", None)
            }
            Self::Wake if enabled && standing && status == "paused_user" => {
                ("wake", Some(json!({"run_now": false})))
            }
            Self::Steer
                if enabled && standing && !note.trim().is_empty() && status != "stopping" =>
            {
                ("steer", Some(json!({"note": note.trim()})))
            }
            _ => return None,
        };
        Some((format!("/api/v1/goals/{id}/{action}"), body))
    }
}

impl Workspace {
    pub(in crate::shell) fn wisp_enabled(&self) -> bool {
        self.client.is_some() && self.hub.data(SETTINGS)["enabled"] == true
    }

    pub(in crate::shell) fn wisp_chat_filter(&self) -> bool {
        self.hub.wisps.chats
    }

    pub(in crate::shell) fn is_wisp_chat(&self, chat: &str) -> bool {
        self.wisp_rows()
            .any(|item| is_thread(item) && item["chat_id"] == chat)
    }

    pub(in crate::shell) fn wisp_chat_filter_control(&self, cx: &Cx) -> Div {
        // A segmented control spanning the sidebar, like Settings' segments,
        // so the two filters read as one choice instead of stray buttons.
        row()
            .debug_selector(|| "chat-wisps-filter".into())
            .w_full()
            .gap_1()
            .p(px(3.))
            .rounded_lg()
            .bg(rgb(hig::SUNKEN))
            .border_1()
            .border_color(rgb(hig::LINE))
            .children(
                [(false, "All chats"), (true, "Wisps")].map(|(selected, caption)| {
                    button(("chat-wisps", selected as usize), caption)
                        .flex_1()
                        .justify_center()
                        .when(selected == self.wisp_chat_filter(), |b| {
                            b.bg(rgb(hig::SELECTED))
                                .text_color(rgb(hig::BLUE))
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .accessibility_label(if selected == self.wisp_chat_filter() {
                            format!("{caption}, selected")
                        } else {
                            caption.to_owned()
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.hub.wisps.chats = selected;
                            if selected {
                                s.refresh_wisps(w, cx);
                            }
                            cx.notify();
                        }))
                }),
            )
    }

    pub(in crate::shell) fn wisp_chats(&self, cx: &Cx) -> Div {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let rows = self
            .wisp_rows()
            .filter(|v| is_thread(v) && title(v).to_lowercase().contains(&query));
        let mut rows = rows.peekable();
        stack()
            .gap_1()
            .children(self.wisp_list_message(
                if rows.peek().is_some() {
                    ""
                } else if query.is_empty() {
                    "No Wisp chats yet."
                } else {
                    "No matches."
                },
                cx,
            ))
            .children(rows.map(|v| self.wisp_row(v, true, false, cx)))
    }

    pub(super) fn wisp_rows(&self) -> impl Iterator<Item = &Value> {
        self.hub
            .rows(LIST, "wisps")
            .iter()
            .filter(|v| valid(field(v, "id")))
    }

    fn wisp(&self, id: &str) -> Option<&Value> {
        self.wisp_rows().find(|v| v["id"] == id)
    }

    pub(in crate::shell::hub) fn sync_wisp_permission(&mut self, enabled: bool) {
        self.hub.data.insert(SETTINGS, json!({"enabled":enabled}));
    }

    pub(in crate::shell) fn refresh_wisp_settings(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.client.is_some() && !self.hub.pending.contains_key(SETTINGS) {
            self.fetch_hub(SETTINGS, "wisps/settings".into(), w, cx);
        }
    }

    pub(super) fn refresh_wisps(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.client.is_some() && !self.hub.pending.contains_key(LIST) {
            self.fetch_hub(LIST, "wisps?include_finished=true".into(), w, cx);
        }
    }

    pub(in crate::shell) fn refresh_visible_wisps(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.wisp_enabled() || self.hub.wisps.feed || self.hub.wisps.chats {
            self.hub.wisps.list_dirty |= self.hub.pending.contains_key(LIST);
            self.refresh_wisps(w, cx);
        }
    }

    pub(super) fn wisp_resource_loaded(&mut self, key: &str, w: &mut Window, cx: &mut Cx) {
        if key == SETTINGS && self.wisp_enabled() && self.hub.data(LIST).is_null() {
            self.refresh_wisps(w, cx);
        }
        if key == LIST {
            if std::mem::take(&mut self.hub.wisps.list_dirty) {
                self.refresh_wisps(w, cx);
            }
            if self.route() != Some(Route::Mission) || !self.hub.wisps.feed {
                return;
            }
            let first = self.wisp_rows().next().map(|v| string(v, "id"));
            if self
                .hub
                .wisps
                .selected
                .as_deref()
                .and_then(|id| self.wisp(id))
                .is_none()
                && let Some(id) = first
            {
                self.select_wisp(&id, w, cx);
            } else if !self.hub.wisps.detail_loading {
                self.load_wisp_detail(w, cx);
            }
        }
    }

    pub(super) fn open_new_wisp(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.client.is_none() {
            self.account.showing = true;
            self.account.url.update(cx, |input, cx| input.focus(w, cx));
            cx.notify();
            return;
        }
        let link = self.hub.link_epoch;
        let from = self.nav.current();
        self.request(
            Method::GET,
            "/api/v1/wisps/settings".into(),
            None,
            w,
            cx,
            move |s, result, w, cx| {
                if s.hub.link_epoch != link || s.nav.current() != from {
                    return;
                }
                if result.is_ok_and(|settings| settings["enabled"] == true) {
                    s.new_wisp(w, cx);
                } else {
                    s.hub_open("/settings/wisps", w, cx);
                }
            },
        );
    }

    pub(super) fn open_wisp_feed(&mut self, selection: Option<&str>, w: &mut Window, cx: &mut Cx) {
        self.hub.wisps.feed = true;
        self.show_route(Route::Mission, w, cx);
        let id = selection
            .map(str::to_owned)
            .or_else(|| self.hub.wisps.selected.clone())
            .or_else(|| self.wisp_rows().next().map(|v| string(v, "id")));
        if let Some(id) = id {
            self.select_wisp(&id, w, cx);
        }
    }

    fn select_wisp(&mut self, id: &str, w: &mut Window, cx: &mut Cx) {
        let wisps = &mut self.hub.wisps;
        if wisps.selected.as_deref() != Some(id) {
            wisps.selected = Some(id.into());
            wisps.detail_scroll = ScrollHandle::new();
            wisps.detail = Value::Null;
            wisps.detail_failed = false;
            wisps.detail_loading = false;
            wisps.detail_serial += 1;
            wisps.steering = None;
        }
        self.load_wisp_detail(w, cx);
        cx.notify();
    }

    fn load_wisp_detail(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some((id, chat)) = self
            .hub
            .wisps
            .selected
            .as_deref()
            .and_then(|id| self.wisp(id))
            .filter(|v| valid(field(v, "chat_id")))
            .map(|v| (string(v, "id"), string(v, "chat_id")))
        else {
            return;
        };
        let wisps = &mut self.hub.wisps;
        wisps.detail_serial += 1;
        let serial = wisps.detail_serial;
        wisps.detail_loading = true;
        self.request(
            Method::GET,
            format!("/api/v1/chats/{chat}/goal"),
            None,
            w,
            cx,
            move |s, result, _, _| {
                let wisps = &mut s.hub.wisps;
                if wisps.detail_serial != serial {
                    return;
                }
                wisps.detail_loading = false;
                match result {
                    Ok(detail) if detail["goal"]["id"] == id => {
                        wisps.detail = detail;
                        wisps.detail_failed = false;
                    }
                    _ => wisps.detail_failed = true,
                }
            },
        );
    }

    fn wisp_write(&mut self, id: &str, action: WispAction, w: &mut Window, cx: &mut Cx) {
        if self.hub.wisps.writing.is_some() {
            return;
        }
        let draft = self.hub.wisps.drafts.get(id).cloned();
        let note = draft
            .as_ref()
            .map(|draft| draft.read(cx).value())
            .unwrap_or_default();
        if matches!(action, WispAction::Steer) && note.trim().is_empty() {
            self.hub.wisps.error = Some((id.to_owned(), "Write instructions for the next check."));
            cx.notify();
            return;
        }
        let Some((path, body)) = self
            .wisp(id)
            .and_then(|v| action.request(v, self.wisp_enabled(), &note))
        else {
            return;
        };
        let id = id.to_owned();
        self.hub.wisps.writing = Some(id.clone());
        self.hub.wisps.error = None;
        self.request(Method::POST, path, body, w, cx, move |s, result, w, cx| {
            s.hub.wisps.writing = None;
            match result {
                Ok(updated) if updated["id"] == id => {
                    // Mutation responses can omit artwork and list-only fields.
                    if let Some(rows) = s
                        .hub
                        .data
                        .get_mut(LIST)
                        .and_then(|v| v["wisps"].as_array_mut())
                        && let Some(row) = rows.iter_mut().find(|row| row["id"] == id)
                    {
                        for key in ["status", "pending_steer_note", "pause_summary"] {
                            if let Some(value) = updated.get(key) {
                                row[key] = value.clone();
                            }
                        }
                    }
                    if matches!(action, WispAction::Steer)
                        && let Some(draft) = draft
                        && draft.read(cx).value() == note
                    {
                        if draft.read(cx).focus_handle(cx).is_focused(w) {
                            w.focus(&s.focus, cx);
                        }
                        s.hub.wisps.drafts.remove(&id);
                        if s.hub.wisps.steering.as_ref() == Some(&id) {
                            s.hub.wisps.steering = None;
                        }
                    }
                }
                Err(reason) => s.hub.wisps.error = Some((id, reason)),
                _ => {
                    s.hub.wisps.error =
                        Some((id, "Unexpected Wisp response. Refresh and try again."))
                }
            }
            s.refresh_visible_wisps(w, cx);
            s.refresh_wisp_settings(w, cx);
        });
    }
}
