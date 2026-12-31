//! Server-backed chat cards, independent of message text and the work log.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};
use vesper_transport::Method;
mod connector;
mod contract;
mod goal;
pub(super) mod push;
#[cfg(test)]
mod tests;
mod ui;
mod wisp;
use contract::*;
pub(super) use ui::{all_day_dates, calendar_summary, calendar_unresolved};

fn valid(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn pending(k: Kind, v: &Value) -> bool {
    match k {
        Kind::Vm => v["state"] == "pending",
        Kind::Audio | Kind::Video | Kind::Mining => false,
        // The outline waits on the person in Learn; building needs nothing.
        Kind::Learning => v["state"] == "outline_ready",
        Kind::Workflow => gate(v).is_some(),
        Kind::Goal => matches!(
            field(v, "status"),
            "pending"
                | "countdown_next"
                | "verdict_countdown"
                | "paused_needs_you"
                | "awaiting_approval"
        ),
        _ => true,
    }
}

#[derive(Default)]
pub(super) struct Cards {
    chat: String,
    anchors: HashMap<String, String>,
    rows: HashMap<Kind, Vec<Value>>,
    failures: HashSet<Kind>,
    remaining: usize,
    epoch: Rc<()>,
    queued: HashSet<Kind>,
    busy: bool,
    error: Option<String>,
    expanded: HashSet<(Kind, String)>,
    // The server returns the decision time, but doesn't distinguish manual
    // scopes on reload. Only describe a choice observed in this session.
    expired_pushes: HashMap<String, String>,
    confirmed_grants: HashSet<String>,
    push_choices: HashMap<String, Decision>,
    hidden_goals: HashSet<String>,
    goal_editor: Option<goal::Editor>,
    input: Option<(Ticket, Entity<InputState>)>,
    connector_readonly: HashSet<String>,
    connector_spaces: HashMap<String, Vec<String>>,
    connector_raw_json: HashSet<String>,
    connector_wisp_after: HashSet<String>,
    connector_copied: HashSet<String>,
    connector_receipts: Vec<connector::Receipt>,
}
fn settled_receipt(v: &Value) -> bool {
    matches!(field(v, "state"), "installed" | "denied" | "failed")
}

impl Cards {
    fn visible(&self, kind: Kind, row: &Value) -> bool {
        kind != Kind::Goal || !self.hidden_goals.contains(field(row, "id"))
    }

    // Presentation only. Keep receiving server updates, including for active goals.
    fn hide_goal(&mut self, id: &str) {
        self.hidden_goals.insert(id.into());
        self.expanded.remove(&(Kind::Goal, id.into()));
        if self
            .goal_editor
            .as_ref()
            .is_some_and(|e| e.source.rows[0]["id"] == id)
        {
            self.goal_editor = None;
        }
        if self
            .input
            .as_ref()
            .is_some_and(|(t, _)| t.kind == Kind::Goal && t.rows[0]["id"] == id)
        {
            self.input = None;
        }
    }

    pub(super) fn has_hidden_goals(&self) -> bool {
        self.rows
            .get(&Kind::Goal)
            .is_some_and(|rows| rows.iter().any(|v| !self.visible(Kind::Goal, v)))
    }

    pub(super) fn show_goals(&mut self) {
        self.hidden_goals.clear();
    }

    fn hide_receipts(&mut self, ids: &[String]) -> bool {
        let Some(vm) = self.rows.get_mut(&Kind::Vm) else {
            return false;
        };
        let before = vm.len();
        vm.retain(|v| !settled_receipt(v) || !ids.iter().any(|id| v["id"] == *id));
        vm.len() != before
    }

    fn has_notice(&self) -> bool {
        self.error.is_some() || !self.failures.is_empty()
    }
    pub(super) fn needs_attention(&self) -> bool {
        self.busy
            || self.has_notice()
            || self
                .rows
                .iter()
                .any(|(k, rows)| rows.iter().any(|v| pending(*k, v)))
    }
    fn receive(&mut self, kind: Kind, value: Option<Value>) -> bool {
        let Some(rows) = value.and_then(|v| kind.rows(&self.chat, v)) else {
            return self.failures.insert(kind);
        };
        let recovered = self.failures.remove(&kind);
        if self.rows.get(&kind).map_or(&[][..], Vec::as_slice) == rows {
            return recovered;
        }
        if kind == Kind::Push {
            self.expired_pushes
                .retain(|id, _| rows.iter().any(|r| r["id"] == *id));
            for old in self.rows.get(&kind).into_iter().flatten() {
                if rows.iter().any(|r| r["id"] == old["id"] && r != old) {
                    self.expired_pushes
                        .entry(field(old, "id").into())
                        .or_insert_with(|| field(old, "head_sha").into());
                }
            }
        }
        if self
            .input
            .as_ref()
            .is_some_and(|(t, _)| t.kind == kind && !t.present(&rows))
        {
            self.input = None
        }
        if kind == Kind::Goal
            && self
                .goal_editor
                .as_ref()
                .is_some_and(|e| !e.source.present(&rows))
        {
            self.goal_editor = None;
        }
        self.expanded.retain(|(k, id)| {
            *k != kind
                || self
                    .rows
                    .get(k)
                    .is_some_and(|old| old.iter().any(|r| r["id"] == *id && rows.contains(r)))
        });
        self.rows.insert(kind, rows);
        true
    }
    pub(super) fn place(&mut self, meta: &[Value], more: bool) {
        use vesper_client_workbenches::engineering::tools::vm_deps::*;
        self.anchors.clear();
        let vm = self.rows.get(&Kind::Vm).map_or(&[][..], Vec::as_slice);
        let jobs = [
            Kind::Audio,
            Kind::Video,
            Kind::Learning,
            Kind::Workflow,
            Kind::Push,
        ];
        if vm.is_empty()
            && !jobs
                .iter()
                .any(|k| self.rows.get(k).is_some_and(|r| !r.is_empty()))
        {
            return;
        }
        let ids: HashSet<_> = meta.iter().filter_map(|m| m["id"].as_str()).collect();
        for k in jobs {
            for v in self.rows.get(&k).into_iter().flatten() {
                if let Some(mid) = v["message_id"].as_str().filter(|mid| ids.contains(mid)) {
                    self.anchors.insert(field(v, "id").into(), mid.into());
                }
            }
        }
        if vm.is_empty() {
            return;
        }
        let requests = vm
            .iter()
            .map(|v| SettledRequestInput {
                id: field(v, "id").into(),
                state: field(v, "state").into(),
                created_at: field(v, "created_at").into(),
                run_id: v["run_id"].as_str().map(str::to_owned),
                completed_at: v["completed_at"].as_str().map(str::to_owned),
            })
            .collect::<Vec<_>>();
        let messages = meta
            .iter()
            .map(|v| AnchorMessageInput {
                id: field(v, "id").into(),
                created_at: field(v, "created_at").into(),
                is_user: v["role"] == "user",
                is_assistant: v["role"] == "assistant",
                run_id: v["run_id"].as_str().map(str::to_owned),
                turn_seq: v["turn_seq"].as_i64(),
            })
            .collect::<Vec<_>>();
        let placement = place_settled_requests(&requests, &messages, &[], false, None, more);
        for (mid, keys) in placement
            .by_message
            .into_iter()
            .chain(placement.after_message)
        {
            for key in keys {
                self.anchors.insert(key, mid.clone());
            }
        }
    }
    fn running(&self) -> bool {
        self.rows.iter().any(|(k, rows)| {
            rows.iter().any(|v| {
                *k == Kind::Mining
                    || (*k == Kind::Vm && v["state"] == "approved")
                    || (*k == Kind::Learning
                        && matches!(
                            field(v, "state"),
                            "scoping" | "researching" | "authoring" | "verifying"
                        ))
                    || (*k == Kind::Goal
                        && matches!(
                            field(v, "status"),
                            "running_worker" | "verifying" | "countdown_next"
                        ))
                    || matches!(
                        field(v, "state"),
                        "running" | "queued" | "installing" | "generating"
                    )
            })
        })
    }
}
impl Document {
    fn cards<'a>(&'a self, anchor: Option<&'a str>) -> impl Iterator<Item = (Kind, &'a Value)> {
        let first = self.session.as_ref().and_then(|s| s.proposal.as_ref());
        ALL.into_iter()
            .flat_map(|k| {
                self.proposals
                    .rows
                    .get(&k)
                    .into_iter()
                    .flatten()
                    .map(move |row| (k, row))
            })
            .filter(move |(k, v)| self.proposals.visible(*k, v))
            .filter(move |(k, v)| match k {
                Kind::Audio
                | Kind::Video
                | Kind::Learning
                | Kind::Workflow
                | Kind::Vm
                | Kind::Push => {
                    self.proposals
                        .anchors
                        .get(field(v, "id"))
                        .map(String::as_str)
                        == anchor
                }
                _ => anchor.is_none(),
            })
            .filter(move |(k, v)| *k != Kind::Persona || !first.is_some_and(|p| v["id"] == p.id))
    }
    pub(super) fn pending_card(&self) -> Option<usize> {
        if self.deleted || self.existing.as_ref() != Some(&self.proposals.chat) {
            return None;
        }
        if let Some(index) = self.meta.iter().position(|m| self.has_push(field(m, "id"))) {
            return Some(index + usize::from(self.more));
        }
        let i = self.cards(None).position(|(k, v)| pending(k, v))?;
        let live = self
            .session
            .as_ref()
            .is_some_and(|s| s.partial.is_some() || (s.busy && self.activity.has_steps()));
        Some(i + self.page.messages.len() + usize::from(self.more) + usize::from(live))
    }
    pub(super) fn card_count(&self) -> usize {
        if self.deleted || self.existing.as_ref() != Some(&self.proposals.chat) {
            return 0;
        }
        self.cards(None).count()
            + usize::from(!self.canvases.is_empty())
            + self.proposals.connector_receipts.len()
            + usize::from(self.proposals.has_notice())
    }
}

impl Workspace {
    fn current_cards(&self, i: usize, epoch: &Rc<()>) -> bool {
        self.client.is_some()
            && self.pages.get(i).is_some_and(|d| {
                !d.deleted
                    && d.existing.as_ref() == Some(&d.proposals.chat)
                    && Rc::ptr_eq(&d.proposals.epoch, epoch)
            })
    }
    pub(super) fn sync_cards(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.read_cards(i, ALL.into_iter().collect(), w, cx)
    }

    pub(super) fn cards_changed(
        &mut self,
        topics: &[&str],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kinds = ALL
            .into_iter()
            .filter(|kind| topics.contains(&"reset") || topics.contains(&kind.topic()))
            .collect();
        self.read_cards(self.visible_chat(), kinds, w, cx);
    }

    pub(super) fn refresh_pushes(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.read_cards(i, HashSet::from([Kind::Push]), w, cx)
    }

    fn read_cards(
        &mut self,
        i: usize,
        mut kinds: HashSet<Kind>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[i];
        let Some(chat) = d
            .existing
            .clone()
            .filter(|c| valid(c) && !d.deleted && self.client.is_some())
        else {
            d.proposals = Cards::default();
            return;
        };
        let p = &mut d.proposals;
        if p.chat != chat {
            kinds.extend(ALL);
            *p = Cards {
                chat: chat.clone(),
                ..Default::default()
            }
        }
        if p.busy || p.remaining != 0 {
            p.queued.extend(kinds);
            return;
        }
        if kinds.is_empty() {
            return;
        }
        p.epoch = Rc::new(());
        p.remaining = kinds.len();
        p.queued.clear();
        for kind in ALL.into_iter().filter(|k| kinds.contains(k)) {
            let epoch = self.pages[i].proposals.epoch.clone();
            self.request_background(
                Method::GET,
                kind.list(&chat),
                None,
                w,
                cx,
                move |ws, res, w, cx| {
                    if !ws.current_cards(i, &epoch) {
                        return;
                    }
                    let d = &mut ws.pages[i];
                    let p = &mut d.proposals;
                    if kind == Kind::Push
                        && let Ok(v) = &res
                        && let Some(rows) = v["requests"].as_array()
                        && d.pushes != *rows
                    {
                        d.activity.update_gate_reports(rows, &d.scroll, cx);
                        d.pushes = rows.clone();
                        d.scroll.invalidate();
                        cx.notify();
                    }
                    if p.receive(kind, res.ok()) {
                        cx.notify();
                        if kind == Kind::Vm {
                            p.hide_receipts(&ws.desktop.dismissed_receipts);
                        }
                        if matches!(
                            kind,
                            Kind::Audio
                                | Kind::Video
                                | Kind::Learning
                                | Kind::Workflow
                                | Kind::Vm
                                | Kind::Push
                        ) {
                            p.place(&d.meta, d.more)
                        }
                        let follow = d.scroll.at_end();
                        d.scroll.invalidate();
                        if follow {
                            d.scroll.scroll_to_bottom()
                        }
                    }
                    p.remaining -= 1;
                    if p.remaining == 0 {
                        if !p.queued.is_empty() {
                            let queued = std::mem::take(&mut p.queued);
                            ws.read_cards(i, queued, w, cx)
                        } else if p.running()
                            || d.pushes
                                .iter()
                                .any(|r| matches!(r["state"].as_str(), Some("staging" | "pushing")))
                            || d.session.as_ref().is_some_and(|s| s.busy)
                        {
                            cx.spawn_in(w, async move |this, cx| {
                                cx.background_executor().timer(Duration::from_secs(5)).await;
                                let _ = this.update_in(cx, |ws, w, cx| {
                                    if ws.current_cards(i, &epoch) && ws.visible_chat() == i {
                                        ws.sync_cards(i, w, cx)
                                    }
                                });
                            })
                            .detach();
                        }
                    }
                },
            );
        }
    }
    fn finish_card(
        &mut self,
        i: usize,
        error: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.pages[i];
        d.proposals.busy = false;
        d.proposals.error = error.map(str::to_string);
        d.proposals.input = None;
        d.scroll.invalidate();
        self.sync_cards(i, w, cx);
        cx.notify();
    }
    // Deliberately not gated on window focus: the confirmation sheet holds key
    // status when it answers, and a first click may land before the window is
    // key. The button click plus the confirmation are the user's gesture.
    fn card_allowed(&self, i: usize, t: &Ticket) -> bool {
        self.visible_chat() == i
            && self.client.is_some()
            && self.pages.get(i).is_some_and(|d| {
                let p = &d.proposals;
                !d.deleted
                    && !d.archived
                    && d.existing.as_ref() == Some(&p.chat)
                    && !p.failures.contains(&t.kind)
                    && (t.kind != Kind::Push || p.expired_push(t.data()).is_none())
                    && p.rows.get(&t.kind).is_some_and(|rows| t.present(rows))
            })
    }
    fn decide_card(
        &mut self,
        i: usize,
        t: Ticket,
        a: Decision,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.card_allowed(i, &t) {
            return;
        }
        let d = &mut self.pages[i];
        let p = &mut d.proposals;
        if p.busy {
            return;
        }
        let needs_input = t.needs_secret() && a == Decision::Approve
            || matches!(
                a,
                Decision::WorkflowChoice("changes")
                    | Decision::GoalAction("custom_reply" | "continue-edited")
            );
        let mut input = String::new();
        if needs_input {
            if let Some((_, e)) = p.input.as_ref().filter(|(ticket, _)| ticket == &t) {
                input = e.read(cx).value().to_string();
                if input.trim().is_empty() {
                    return;
                }
            } else {
                let e = cx.new(|cx| {
                    InputState::new(w, cx).masked(t.needs_secret()).placeholder(
                        if t.needs_secret() {
                            "Enter secret"
                        } else {
                            "Enter your instructions"
                        },
                    )
                });
                e.update(cx, |s, cx| s.focus(w, cx));
                p.input = Some((t, e));
                d.scroll.invalidate();
                cx.notify();
                return;
            }
        }
        let chat = p.chat.clone();
        let mut reviewed = &t;
        let edited;
        if a == Decision::Approve
            && let Some(editor) = p.goal_editor.as_mut().filter(|e| e.source == t)
        {
            match editor.edited(cx) {
                Ok(ticket) => {
                    edited = ticket;
                    reviewed = &edited;
                    editor.error = None;
                }
                Err(e) => {
                    editor.error = Some(e);
                    d.scroll.invalidate();
                    cx.notify();
                    return;
                }
            }
        }
        let Some((path, mut body)) = reviewed.post(&chat, a, &input) else {
            return;
        };
        if t.kind == Kind::Connector && a == Decision::Approve {
            let pid = field(t.data(), "id");
            if let Some(obj) = body.as_mut().and_then(Value::as_object_mut) {
                if let Some(spaces) = p.connector_spaces.get(pid) {
                    obj.insert("space_ids".to_owned(), serde_json::json!(spaces));
                }
                let alt_ro = field(&t.data()["template"], "alt_readonly_url");
                if !alt_ro.is_empty() && p.connector_readonly.contains(pid) {
                    obj.insert("url".to_owned(), serde_json::json!(alt_ro));
                }
            }
        }
        p.busy = true;
        p.epoch = Rc::new(());
        p.remaining = 0;
        p.error = None;
        p.queued.clear();
        let epoch = p.epoch.clone();
        let authenticate = t.authenticate(a)
            || (a == Decision::Approve
                && match t.kind {
                    Kind::Connector => self.requires_touch("connector_approvals"),
                    Kind::Secret => self.requires_touch("secret_approvals"),
                    _ => false,
                });
        let (title, confirm) = if t.kind == Kind::Push {
            match a {
                Decision::Approve => ("Push this commit once?".to_owned(), "Push once"),
                Decision::OverridePush
                    if inspector::gate_inconclusive(&t.data()["gate_report"]) =>
                {
                    (
                        "Proceed without local gate checks?".to_owned(),
                        "Proceed once",
                    )
                }
                Decision::OverridePush => (
                    "Override failed gates and push once?".to_owned(),
                    "Override & push once",
                ),
                Decision::AlwaysPush => (
                    format!("Always allow pushes to {}?", field(t.data(), "repository")),
                    "Allow for this repository",
                ),
                Decision::Reject => ("Decline this push?".to_owned(), "Decline push"),
                _ => unreachable!(),
            }
        } else if t.kind == Kind::Goal && a == Decision::Approve && wisp::is_draft(t.data()) {
            (
                if t.data()["draft_contract"]["updates_goal_id"].is_string() {
                    "Apply these background task changes?".into()
                } else {
                    "Release this background task and queue the first check now?".into()
                },
                if t.data()["draft_contract"]["updates_goal_id"].is_string() {
                    "Apply changes"
                } else {
                    "Release background task"
                },
            )
        } else {
            (format!("{}?", ui::label(&t, a)), "Confirm")
        };
        let description = if t.kind == Kind::Push {
            push::confirmation(t.data(), &self.pages[i].meta, a)
        } else if t.kind == Kind::Goal && a == Decision::Approve && wisp::is_draft(t.data()) {
            format!(
                "{}\nExecution · {}\nNotify me · {}",
                ui::summary(reviewed),
                placement::execution(&reviewed.data()["draft_contract"]),
                wisp::policy(&reviewed.data()["draft_contract"])
            )
        } else {
            ui::summary(reviewed)
        };
        let prompt = w.prompt(
            PromptLevel::Warning,
            &title,
            Some(&description),
            &["Cancel", confirm],
            cx,
        );
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let confirmed=matches!(prompt.await,Ok(1));
            let authorized = if confirmed && authenticate {
                #[cfg(target_os="macos")]
                { cx.background_executor().spawn(async{permissions::authenticate_device()}).await }
                #[cfg(not(target_os="macos"))]
                { false }
            } else { true };
            let _=this.update_in(cx,|ws,w,cx|{
                if !ws.current_cards(i,&epoch){return}
                if !confirmed || !ws.card_allowed(i,&t){
                    ws.finish_card(i,None,w,cx);return
                }
                if !authorized{
                    ws.finish_card(i,Some("Device authorization required. No changes were made."),w,cx);return
                }
                // Re-read only this source. A matching ID alone is insufficient
                // after an edit, a guard finding or a change of scope.
                ws.request(Method::GET,t.kind.list(&chat),None,w,cx,move |ws,res,w,cx|{
                    if !ws.current_cards(i,&epoch){return}
                    let current=res.ok().and_then(|v|t.kind.rows(&chat,v));
                    if !ws.card_allowed(i,&t) || !current.is_some_and(|rows|t.present(&rows)){
                        if t.kind == Kind::Push {
                            ws.pages[i].proposals.expired_pushes.insert(field(t.data(),"id").into(),field(t.data(),"head_sha").into());
                        }
                        let msg="Could not verify this request. Review the latest card and try again.";
                        ws.finish_card(i,Some(msg),w,cx);
                        return
                    }
                    ws.request(Method::POST,path,body,w,cx,move|ws,res,w,cx|{
                        if !ws.current_cards(i,&epoch){return}
                        match res {
                            Err(e)=>ws.finish_card(i,Some(e),w,cx),
                            Ok(v)=>ws.card_result(i,t,a,v,w,cx),
                        }
                    });
                });
            });
        }).detach();
    }

    fn card_result(
        &mut self,
        i: usize,
        t: Ticket,
        a: Decision,
        v: Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut open_wisp_prompt: Option<String> = None;
        if t.kind == Kind::Connector && a == Decision::Approve {
            let pid = field(t.data(), "id");
            let had_auth_url = v["authorize_url"].as_str().is_some_and(|url| {
                url::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.has_host())
            });
            if had_auth_url
                && self.visible_chat() == i
                && let Some(url) = v["authorize_url"].as_str()
            {
                cx.open_url(url);
            }
            let space_ids: Vec<String> = self.pages[i]
                .proposals
                .connector_spaces
                .get(pid)
                .cloned()
                .unwrap_or_else(|| {
                    array(t.data(), "space_ids")
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                });
            let scope = if space_ids.is_empty() {
                "All Spaces".to_owned()
            } else {
                let names: Vec<String> = space_ids
                    .iter()
                    .map(|sid| {
                        self.spaces
                            .iter()
                            .find(|s| s.id == *sid)
                            .map(|s| s.name.clone())
                            .unwrap_or_else(|| "Restricted Space".into())
                    })
                    .collect();
                names.join(", ")
            };
            let draft_after = self.pages[i].proposals.connector_wisp_after.remove(pid);
            if let Some(receipt) = connector::receipt_from_response(t.data(), &v, scope) {
                if draft_after && !had_auth_url {
                    open_wisp_prompt = receipt
                        .suggested_task
                        .as_ref()
                        .map(|(_, prompt)| prompt.clone());
                }
                self.pages[i].proposals.connector_receipts.push(receipt);
            }
            self.pages[i].proposals.connector_readonly.remove(pid);
            self.pages[i].proposals.connector_spaces.remove(pid);
            self.pages[i].proposals.connector_raw_json.remove(pid);
            self.pages[i].proposals.connector_copied.remove(pid);
        }
        let d = &mut self.pages[i];
        if t.kind == Kind::Push && v["id"] == t.data()["id"] {
            d.proposals.push_choices.insert(field(&v, "id").into(), a);
            if let Some(row) = d.pushes.iter_mut().find(|r| r["id"] == v["id"])
                && let (Some(current), Some(update)) = (row.as_object_mut(), v.as_object())
            {
                current.extend(update.clone());
                d.activity.update_gate_reports(&d.pushes, &d.scroll, cx);
                d.scroll.invalidate();
            }
        }
        // Keep jobs and partial batches until the authoritative refresh.
        if !matches!(
            t.kind,
            Kind::Workflow | Kind::Audio | Kind::Vm | Kind::Calendar | Kind::Goal
        ) && let Some(rows) = d.proposals.rows.get_mut(&t.kind)
        {
            rows.retain(|r| !t.rows.contains(r))
        }
        if let Some(s) = d.session.as_mut().filter(|s| s.ready()) {
            s.submit(crate::live::Intent::Refresh)
        }
        let message = (!array(&v, "failed").is_empty()).then_some(
            "Some calendar changes could not be approved. Review the remaining requests.",
        );
        if t.kind == Kind::Push && a == Decision::AlwaysPush && v["id"] == t.data()["id"] {
            self.verify_push_policy(i, v, w, cx);
        }
        self.finish_card(i, message, w, cx);
        if let Some(prompt) = open_wisp_prompt {
            self.new_wisp_with_prompt(prompt, w, cx);
        }
        self.refresh_context(i, w, cx);
        self.hub_changed(w, cx);
    }
}

#[cfg(any(test, feature = "snapshots"))]
impl Cards {
    #[cfg(feature = "snapshots")]
    pub(super) fn push_sample(&mut self) -> Vec<Value> {
        self.chat = "review".into();
        self.receive(Kind::Push,Some(serde_json::json!({"requests":[{
            "id":"push-1", "message_id":"reply","state":"pending",
            "repository":"liamphmurphy/vesper", "branch":"feat/desktop-guidelines","base_branch":"main",
            "head_sha":"07e16d699e41312fe00ea8ac91793c90e74b0579",
            "title":"Show the scope of a repository approval", "draft":false,
            "files":[{},{}],"commits":[{},{},{}], "gate_report":{"status":"passed","require_override":false}
        }]})));
        self.rows[&Kind::Push].clone()
    }
    pub(super) fn wisp_sample(&mut self) {
        self.chat = "review".into();
        self.receive(Kind::Goal,Some(serde_json::json!({"proposals":[{
            "id":"watch","chat_id":"review","status":"pending","mode":"contract","draft_contract":{
                "title":"Trail shoe watch","lifetime":"standing","criteria":[],"read_only":true,
                "original_prompt":"Check the price of the blue Ridge 2 shoes in size 10.",
                "notify_policy":{"text":"the price drops below $90."},"max_spend_usd":2,"budget_period":"week","plan_eligible":true,
                "wake_sources":[{"kind":"interval","interval_sec":21600}],
                "placement":{"mode":"require","targets":["label:always-on"]},
                "runner_choices":[{"id":"studio","name":"Mac mini","os":"macOS","isolation":"microvm","labels":["always-on"]}]
            }
        }]})));
    }
    #[cfg(feature = "snapshots")]
    pub(super) fn learning_sample(&mut self, state: &str) {
        self.chat = "review".into();
        self.receive(
            Kind::Learning,
            Some(serde_json::json!({"modules":[{
                "id":"module-1","chat_id":"review","message_id":"reply","state":state,"error":"",
                "topic":"Spaced Repetition Basics","level":"new","minutes_budget":15
            }]})),
        );
    }
    pub(super) fn skill_sample(&mut self, locked: bool) {
        use serde_json::json;
        self.chat = "review".into();
        self.receive(Kind::Skill,Some(json!({"proposals":[{
 "id":"skill-1","chat_id":"review","name":"verify-desktop-release","scope":"project","target_id":"Vesper","status":"pending","kind":"auto_mined",
 "guard_status":if locked{"flagged"}else{"clean"},"guard_findings":if locked{vec!["Contains an unreviewed external reference."]}else{vec![]},
 "body":"# Verify the release\nCheck the installer and search across apps.","description":"Run the installer and global search checks before publishing a desktop release.",
 "evidence_summary":"The last release check caught a search timeout.","max_skills":30,"resolved_skill_count":12,"source_kind":"ci_failure_resolved"
 }]})));
    }
}
