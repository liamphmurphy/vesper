//! Session snapshots contain only user work and stable server identifiers.
//! Transcripts, approvals, recording consent and pending requests are never replayed.
use super::*;
use crate::shell::style as hig;
use crate::{
    desktop::{self, Frame, Login, Store},
    navigation::SavedTabs,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, time::Duration};

#[derive(Default)]
pub(super) struct Desktop {
    pub(super) slot: u32,
    pub(super) targets: std::collections::BTreeMap<u64, Vec<(Route, String)>>,
    pub(super) dismissed_receipts: Vec<String>,
    pub(super) host_status: Option<String>,
    pub(super) host_error: bool,
    pub(super) local_machines: Value,
    pub(super) embedded: bool,
    pub(super) preferences: Value,
    pub(super) local_appearance: Value,
    #[cfg(target_os = "macos")]
    pub(super) sandbox_prep: Value,
    pub(super) legacy: Option<Value>,
    pub(super) links: Vec<String>,
    pub(super) external_links: Vec<String>,
    pub(super) intake: Option<intake::Picker>,
    pub(super) pending_shots: Vec<std::path::PathBuf>,
    pub(super) pending_files: Vec<std::path::PathBuf>,
    windows: std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<u32>>>,
    pub(super) store: Option<Store>,
    pub(super) login: Option<Login>,
    pub(super) scope: Option<String>,
    pub(super) warning: Option<&'static str>,
    pub(super) offline: bool,
    pub(super) expired: bool,
    pub(super) retry: bool,
    pub(super) sign_out: bool,
    pending: bool,
    frame: Option<Frame>,
    last_frame: Option<Frame>,
    hash: Option<ring::digest::Digest>,
    pastes: std::collections::HashSet<String>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u32,
    #[serde(default)]
    dismissed_receipts: Vec<String>,
    tabs: SavedTabs,
    #[serde(default)]
    split: Option<(usize, bool, bool, bool)>,
    pages: Vec<Draft>,
    area: sidebar::Area,
    sidebar: bool,
    compact: bool,
    #[serde(default)]
    appearance: hub::Appearance,
    #[serde(default)]
    local_appearance: Value,
    #[serde(default)]
    terminal: Value,
    inspector: bool,
    #[serde(default)]
    locations: std::collections::BTreeMap<u64, spaces::Location>,
    #[serde(default)]
    targets: std::collections::BTreeMap<u64, Vec<(Route, String)>>,
    space: Option<String>,
    knowledge: knowledge::Recovery,
    #[serde(default)]
    note_slot: u64,
    #[serde(default)]
    parked_notes: HashMap<u64, knowledge::Recovery>,
    #[serde(default)]
    destinations: (String, bool, String),
    #[serde(default)]
    reader_offsets: std::collections::BTreeMap<String, i32>,
    #[serde(default)]
    creative: Vec<Value>,
    #[serde(default)]
    cells: Vec<Value>,
    #[serde(default)]
    quiz_receipts: Vec<((String, u64), String)>,
}
#[derive(Serialize, Deserialize)]
struct Draft {
    #[serde(default)]
    route: Option<Route>,
    index: usize,
    id: Option<String>,
    space: Option<String>,
    title: String,
    text: String,
    choices: crate::live::Choices,
    #[serde(default)]
    outgoing: Option<outgoing::Saved>,
    saved: bool,
    inline: bool,
    local: bool,
    archived: bool,
    #[serde(default)]
    editing: bool,
}
const LOCAL: &str = "scratch-v1";
const BAD_FILE: &str = "Saved workspace unreadable. The file was left in place.";
impl Workspace {
    pub fn resume_desktop(
        &mut self,
        startup: Result<(Store, Option<Login>), &'static str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "linux")]
        self.linux_close_check(w, cx);
        if !host::managed() {
            self.apply_palette(w, cx);
            cx.observe_window_appearance(w, |ws, w, cx| {
                if ws.appearance_preference().mode == "system" {
                    ws.apply_palette(w, cx);
                    cx.notify();
                }
            })
            .detach();
        }
        let (store, login) = match startup {
            Ok(data) => data,
            Err(e) => {
                self.desktop.warning = Some(e);
                cx.notify();
                return;
            }
        };
        self.desktop.store = Some(store);
        self.desktop.frame = Some(Frame::from(w.window_bounds()));
        self.desktop.pending = true;
        cx.observe_window_bounds(w, |this, w, _| {
            this.desktop.frame = Some(Frame::from(w.window_bounds()));
        })
        .detach();
        cx.observe_self(|this, _| this.desktop.pending = true)
            .detach();
        cx.on_release(|this, cx| {
            this.flush_desktop(cx);
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.flush_desktop(cx);
            async {}
        })
        .detach();
        if let Some(login) = login {
            self.account
                .url
                .update(cx, |u, cx| u.set_value(login.profile.url.clone(), w, cx));
            self.desktop.login = Some(login.clone());
            self.begin(login.profile, false, w, cx);
        } else if !host::managed() {
            self.restore_snapshot(LOCAL.into(), w, cx);
        }
        cx.spawn_in(w, async move |this, cx| {
            let mut tick = 0u32;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(750))
                    .await;
                tick = tick.wrapping_add(1);
                if this
                    .update_in(cx, |ws, w, cx| {
                        if (ws.desktop.pending || ws.desktop.frame != ws.desktop.last_frame)
                            && !ws.flush_desktop(cx)
                        {
                            cx.notify();
                        }
                        if tick.is_multiple_of(12) && ws.desktop.retry && !ws.account.loading {
                            ws.retry_connection(w, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn snapshot(&self, cx: &App) -> Snapshot {
        let pages = self
            .pages
            .iter()
            .enumerate()
            .filter_map(|(i, d)| {
                if d.dock_only
                    || d.deleted
                    || d.options.temporary
                    || d.extra["temporary"] == true
                    || d.outgoing
                        .as_ref()
                        .is_some_and(outgoing::Outgoing::temporary)
                {
                    return None;
                }
                // A sign-in never transfers local scratch documents or their contents.
                let local = d.session.is_none() && d.existing.is_none();
                if self.desktop.login.is_some()
                    && local
                    && d.route.is_none()
                    && !matches!(i, NOTE | SPACES)
                {
                    return None;
                }
                let inline = self.is_inline_draft(i);
                let text = d.editor.read(cx).value();
                if !self.nav.references(i) && self.unsent_blank(i, cx) {
                    return None;
                }
                let mut choices = d.options.clone();
                choices.voice = false;
                Some(Draft {
                    route: d.route,
                    index: i,
                    id: d.existing.clone(),
                    space: d.space_id.clone(),
                    title: d.page.title.clone(),
                    text: if local && d.route.is_none() && self.desktop.login.is_some() {
                        String::new()
                    } else {
                        text.to_string()
                    },
                    choices,
                    outgoing: d
                        .outgoing
                        .as_ref()
                        .and_then(|o| o.snapshot(d.existing.is_some())),
                    saved: d.saved,
                    inline,
                    local: d.existing.is_none() && d.session.is_none(),
                    archived: d.archived,
                    editing: d.editing,
                })
            })
            .collect();
        Snapshot {
            version: 1,
            dismissed_receipts: self.desktop.dismissed_receipts.clone(),
            tabs: self.nav.snapshot(),
            split: self
                .split
                .map(|p| (p.other, p.vertical, p.reversed, p.zoom)),
            pages,
            area: self.area,
            sidebar: self.sidebar_open,
            compact: self.compact,
            appearance: self.hub.appearance,
            local_appearance: self.desktop.local_appearance.clone(),
            terminal: serde_json::to_value(&self.terminal.read(cx).preferences).unwrap_or_default(),
            inspector: self.inspector,
            space: self.space_view.id.clone(),
            locations: self.locations(cx),
            targets: self.desktop.targets.clone(),
            knowledge: self.note_recovery(cx),
            note_slot: self.note_slot,
            parked_notes: self
                .restored_notes
                .iter()
                .map(|(key, v)| (*key, v.clone()))
                .chain(
                    self.parked_notes
                        .iter()
                        .map(|(key, k)| (*key, Self::recover_editor(k, cx))),
                )
                .collect(),
            destinations: self.hub.preferences(),
            reader_offsets: self.hub.reading_positions(),
            creative: self.creative_drafts(),
            cells: self.sheet_drafts(cx),
            quiz_receipts: self
                .hub
                .quiz_receipts
                .iter()
                .filter(|(_, note)| {
                    note.starts_with("Reviewed") || note.as_str() == "Added to deck"
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        }
    }

    pub(super) fn flush_desktop(&mut self, cx: &App) -> bool {
        self.desktop.pending = false;
        if self.desktop.frame != self.desktop.last_frame
            && let Some(frame) = self.desktop.frame
        {
            if self.desktop.slot == 0 && !cfg!(feature = "snapshots") {
                frame.save();
            }
            self.desktop.last_frame = Some(frame);
        }
        let (Some(store), Some(scope)) = (&self.desktop.store, &self.desktop.scope) else {
            if !self.sheet_drafts(cx).is_empty() {
                self.desktop.warning = Some(
                    "Save or resolve your Sheets edits before closing. Encrypted recovery is unavailable.",
                );
                return false;
            }
            return true;
        };
        let snapshot = self.snapshot(cx);
        let Ok(bytes) = serde_json::to_vec(&snapshot) else {
            return false;
        };
        let hash = ring::digest::digest(&ring::digest::SHA256, &bytes);
        if self
            .desktop
            .hash
            .as_ref()
            .is_some_and(|h| h.as_ref() == hash.as_ref())
        {
            return true;
        }
        // Encrypt each pasted image once. Never serialize pixels into the
        // size-limited workspace or write clipboard contents to a temp file.
        let mut pastes = std::collections::HashSet::new();
        for file in snapshot.pages.iter().flat_map(|d| {
            d.choices
                .files
                .iter()
                .chain(d.outgoing.iter().flat_map(|o| {
                    std::iter::once(&o.draft)
                        .chain(o.next.iter())
                        .flat_map(|draft| &draft.choices.files)
                }))
        }) {
            if let crate::live::Attachment::Paste {
                paste,
                image: Some(image),
            } = file
            {
                let key = format!("{scope}/clipboard/{paste}");
                if !self.desktop.pastes.contains(&key)
                    && let Err(e) = store.write(&key, image.bytes().to_vec())
                {
                    self.desktop.warning = Some(e);
                    self.desktop.pending = true;
                    return false;
                }
                pastes.insert(key);
            }
        }
        if let Err(e) = store.write(scope, bytes) {
            self.desktop.warning = Some(e);
            self.desktop.pending = true;
            return false;
        }
        for expired in self.desktop.pastes.difference(&pastes) {
            store.remove(expired);
        }
        self.desktop.pastes = pastes;
        self.desktop.hash = Some(hash);
        true
    }

    pub(super) fn restore_snapshot(
        &mut self,
        scope: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(store) = self.desktop.store.clone() else {
            return false;
        };
        self.desktop.scope = None;
        self.desktop.pastes.clear();
        self.desktop.dismissed_receipts.clear();
        self.desktop.hash = None;
        let scope = window_scope(scope, self.desktop.slot);
        self.restore_take(&scope, w, cx);
        let data = match store.read(&scope) {
            Ok(data) => data,
            Err(e) => {
                self.desktop.warning = Some(e);
                return false;
            }
        };
        let Some(bytes) = data else {
            self.desktop.scope = Some(scope);
            return false;
        };
        let Ok(mut saved) = serde_json::from_slice::<Snapshot>(&bytes) else {
            self.desktop.warning = Some(BAD_FILE);
            return false;
        };
        if saved.version != 1 {
            self.desktop.warning = Some(BAD_FILE);
            return false;
        }
        for draft in &mut saved.pages {
            let pending = draft.outgoing.is_some();
            for files in std::iter::once(&mut draft.choices.files).chain(
                draft.outgoing.iter_mut().flat_map(|o| {
                    std::iter::once(&mut o.draft)
                        .chain(o.next.iter_mut())
                        .map(|draft| &mut draft.choices.files)
                }),
            ) {
                // An outgoing retry must never silently omit a missing attachment.
                files.retain_mut(|file| {
                    let crate::live::Attachment::Paste { paste, .. } = file else {
                        if let crate::live::Attachment::File(path) = file
                            && !path.is_file()
                        {
                            self.desktop.warning = Some(
                                "A draft attachment is missing. Attach it again before sending.",
                            );
                            return pending;
                        }
                        return true;
                    };
                    let key = format!("{scope}/clipboard/{paste}");
                    if let Ok(Some(bytes)) = store.read(&key)
                        && let Ok(restored) = crate::live::Attachment::pasted(bytes)
                    {
                        self.desktop.pastes.insert(key);
                        *file = restored;
                        true
                    } else {
                        self.desktop.warning = Some(
                            "A pasted image could not be restored. Paste it again before sending.",
                        );
                        pending
                    }
                });
            }
        }
        self.desktop.scope = Some(scope);
        self.apply_snapshot(saved, w, cx)
    }

    fn apply_snapshot(&mut self, saved: Snapshot, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut ids = HashMap::new();
        self.desktop.dismissed_receipts = saved.dismissed_receipts;
        self.terminal.update(cx, |term, cx| {
            term.preferences = serde_json::from_value(saved.terminal).unwrap_or_default();
            cx.notify();
        });
        for draft in saved.pages {
            let index = if let Some(route) = draft.route {
                self.route_index(route, w, cx)
            } else if draft.index <= SPACES {
                draft.index
            } else if let Some(i) = draft.id.as_ref().and_then(|id| {
                self.pages
                    .iter()
                    .position(|d| d.existing.as_ref() == Some(id))
            }) {
                i
            } else {
                self.pages
                    .push(Document::new(Page::chat(&draft.title), false, w, cx));
                self.pages.len() - 1
            };
            ids.insert(draft.index, index);
            let d = &mut self.pages[index];
            d.existing = draft.id;
            d.space_id = draft.space;
            d.saved = draft.saved;
            d.archived = draft.archived;
            d.options = draft.choices;
            d.outgoing = draft.outgoing.map(outgoing::Outgoing::restored);
            if draft.inline
                && let Some(space) = &d.space_id
            {
                self.space_view.drafts.insert(space.clone(), index);
            }
            // Never re-arm an edit against a potentially different last message.
            if draft.editing {
                d.notice = Some("Recovered edit as an unsent draft.".into());
            }
            if !draft.local
                && (d.existing.is_none()
                    || d.outgoing.is_some()
                    || !draft.text.is_empty()
                    || !d.options.files.is_empty()
                    || !d.options.context_refs.is_empty())
            {
                self.attach_chat(index, w, cx);
            }
            self.pages[index]
                .editor
                .update(cx, |s, cx| s.set_value(draft.text, w, cx));
        }
        self.hub.restore_preferences(saved.destinations);
        self.hub.restore_reading_positions(saved.reader_offsets);
        self.restore_creative(saved.creative);
        self.restore_sheet_drafts(saved.cells);
        self.hub.quiz_receipts = saved.quiz_receipts.into_iter().collect();
        self.area = saved.area;
        self.sidebar_open = saved.sidebar;
        self.compact = saved.compact;
        self.hub.appearance = saved.appearance;
        if !host::managed() {
            self.desktop.local_appearance = saved.local_appearance;
            self.apply_palette(w, cx);
        }
        self.inspector = saved.inspector;
        self.note_slot = saved.note_slot;
        self.restored_notes = saved.parked_notes;
        self.parked_notes.clear();
        self.restore_note(saved.knowledge, w, cx);
        let Some(nav) = Navigation::restore(saved.tabs, &ids) else {
            return false;
        };
        self.split = saved.split.and_then(|(i, vertical, reversed, zoom)| {
            Some(panes::Split {
                active: nav.current(),
                other: *ids.get(&i)?,
                vertical,
                reversed,
                zoom,
            })
        });
        self.nav = nav;
        self.pages[self.nav.current()].inspector_open = saved.inspector;
        self.desktop.targets = saved.targets;
        self.set_locations(saved.locations);
        self.sync_split();
        if self.client.is_some() && (self.nav.current() == SPACES || saved.space.is_some()) {
            self.restore_space(saved.space, w, cx);
        }
        self.focus_document(w, cx);
        true
    }

    pub(super) fn retry_connection(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.account.loading || self.desktop.expired {
            return;
        }
        if let Some(login) = self.desktop.login.clone() {
            self.begin(login.profile, false, w, cx);
        }
    }

    pub(super) fn forget_login(&mut self, cx: &mut Context<Self>) {
        self.excerpt = None;
        self.desktop.sign_out = false;
        if !self.flush_desktop(cx) {
            cx.notify();
            return;
        }
        if !cfg!(feature = "snapshots")
            && !(cfg!(target_os = "linux")
                && (self.desktop.embedded
                    || self.desktop.store.is_none()
                    || std::env::var_os("VESPER_USER_DATA_DIR").is_some()))
            && let Err(e) = desktop::forget()
        {
            self.desktop.warning = Some(e);
            cx.notify();
            return;
        }
        self.desktop.scope = None;
        self.desktop.login = None;
        cx.quit();
    }
    pub(super) fn desktop_status(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.desktop;
        let mut row = div()
            .flex()
            .items_center()
            .px_4()
            .py_1()
            .gap_2()
            .text_xs()
            .bg(rgb(SURFACE));
        if let Some(status) = &state.host_status {
            row = row.child(status.clone());
            if state.host_error {
                row = row.child(
                    Button::new("restart-host")
                        .small()
                        .label("Restart server")
                        .on_click(cx.listener(|_, _, _, cx| host::restart(cx))),
                );
            }
        } else if state.sign_out {
            row = row
                .child(
                    "Forget this device’s sign-in and quit? Saved drafts remain encrypted on this device.",
                )
                .child(
                    Button::new("forget")
                        .small()
                        .label("Sign out and quit")
                        .on_click(cx.listener(|this, _, _, cx| this.forget_login(cx))),
                )
                .child(
                    Button::new("stay")
                        .small()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.desktop.sign_out = false;
                            cx.notify()
                        })),
                );
        } else if let Some(e) = state.warning {
            row = row.child(e).text_color(rgb(hig::ORANGE)).child(
                Button::new("dismiss-warning")
                    .small()
                    .ghost()
                    .icon(IconName::Close)
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.desktop.warning = None;
                        cx.notify()
                    })),
            );
        } else if state.expired {
            row = row.child("Session expired. Your drafts are safe.").child(
                Button::new("reauth")
                    .small()
                    .label("Sign in")
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.account.showing = true;
                        cx.notify()
                    })),
            );
        } else if self.account.loading && !self.account.showing {
            row = row.child("Connecting to Vesper…");
        } else if state.offline {
            row = row.child("Offline · Reconnecting…").child(
                Button::new("retry-desktop")
                    .small()
                    .label("Retry")
                    .on_click(cx.listener(|this, _, w, cx| this.retry_connection(w, cx))),
            );
        } else {
            row = row.hidden();
        }
        row
    }
}

impl Workspace {
    pub(super) fn watch_connection(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let changes = self.client.as_ref().unwrap().changes();
        self.refresh_wisp_settings(w, cx);
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(change) = changes.recv().await {
                if !matches!(
                    this.update_in(cx, |ws, w, cx| {
                        if ws.account.epoch != epoch {
                            return false;
                        }
                        match change {
                            crate::live::Change::Online(online) => {
                                ws.desktop.offline = !online;
                                if online {
                                    if ws.nav.current() == SPACES {
                                        ws.restore_space(ws.space_view.id.clone(), w, cx);
                                    }
                                    ws.sync_knowledge(w, cx);
                                    ws.refresh_wisp_settings(w, cx);
                                    ws.refresh_visible_wisps(w, cx);
                                }
                            }
                            crate::live::Change::Expired => ws.desktop.expired = true,
                            crate::live::Change::Cards(topics) => {
                                ws.cards_changed(&topics, w, cx);
                                if topics.contains(&"goal") || topics.contains(&"reset") {
                                    ws.refresh_visible_wisps(w, cx);
                                }
                            }
                            crate::live::Change::Hub => {
                                ws.hub_changed(w, cx);
                                ws.refresh_visible_wisps(w, cx);
                                ws.refresh_recent(w, cx);
                            }
                            crate::live::Change::Knowledge => ws.sync_knowledge(w, cx),
                        }
                        cx.notify();
                        true
                    }),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn replace_sessions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        for i in 0..self.pages.len() {
            if self.pages[i].session.is_some() {
                let draft = self.pages[i].editor.read(cx).value();
                self.pages[i].mutating = false;
                let d = &mut self.pages[i];
                if d.pending_send() {
                    // The old session can no longer report a receipt.
                    d.outgoing = d
                        .outgoing
                        .as_ref()
                        .and_then(|o| o.snapshot(d.existing.is_some()))
                        .map(outgoing::Outgoing::restored);
                }
                self.attach_chat(i, w, cx);
                self.pages[i]
                    .editor
                    .update(cx, |s, cx| s.set_value(draft, w, cx));
            }
        }
        self.knowledge.saving = false;
        self.sync_knowledge(w, cx);
        self.focus_document(w, cx);
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use gpui_component::Root;
    use vesper_transport::{AuthConfig, Profile};

    #[gpui::test]
    fn host_terminal_survives_navigation_outside_saved_drafts(cx: &mut TestAppContext) {
        use vesper_terminal::{Close, HostShell, dimensions, text};
        cx.update(gpui_component::init);
        let home = tempfile::tempdir().unwrap();
        for group in crate::live::chat_catalog_fixture().as_array().unwrap() {
            let harness = group["harness"].as_str().unwrap();
            let mut workspace = None;
            let window = cx.open_window(size(px(760.), px(760.)), |w, cx| {
                let view = cx.new(|cx| Workspace::new(w, cx));
                workspace = Some(view.clone());
                Root::new(view, w, cx)
            });
            let view = workspace.unwrap();
            let launch = HostShell {
                shell: "/bin/sh".into(),
                home: home.path().into(),
                cwd: home.path().into(),
            };
            let (id, pid) = window
                .update(cx, |_, w, cx| {
                    view.update(cx, |ws, cx| {
                        ws.navigate(0, w, cx);
                        ws.pages[0].options.harness = Some(harness.into());
                        ws.terminal.update(cx, |term, _| {
                            let id = term
                                .tabs
                                .sessions
                                .open(launch.clone(), dimensions(80, 24))
                                .unwrap();
                            let session = term.tabs.sessions.get(id).unwrap();
                            session.hide();
                            session.send(b"printf 'terminal-%s' private\r").unwrap();
                            (id, session.pid())
                        })
                    })
                })
                .unwrap();
            cx.run_until_parked();
            cx.simulate_keystrokes(window.into(), "d r a f t");
            window
                .update(cx, |_, w, cx| {
                    view.update(cx, |ws, cx| {
                        ws.navigate(NOTE, w, cx);
                        let mut bad = launch.clone();
                        bad.cwd = home.path().join("unavailable");
                        ws.terminal.update(cx, |term, _| {
                            let sessions = &mut term.tabs.sessions;
                            assert!(sessions.open(bad, dimensions(80, 24)).is_err());
                            let second = sessions.open(launch.clone(), dimensions(80, 24)).unwrap();
                            assert!(matches!(sessions.request_close(second), Close::Confirm(_)));
                            sessions.confirm_close(second);
                        });
                        ws.navigate(0, w, cx);
                        let session = ws.terminal.read(cx).tabs.sessions.get(id).unwrap();
                        assert_eq!(session.pid(), pid);
                        let start = std::time::Instant::now();
                        while !session.inspect(text).contains("terminal-private") {
                            assert!(start.elapsed() < Duration::from_secs(5));
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        assert_eq!(
                            ws.terminal.read(cx).tabs.sessions.destination(id),
                            Some(&launch)
                        );
                        assert_eq!(ws.pages[0].options.harness.as_deref(), Some(harness));
                        let encoded = serde_json::to_string(&ws.snapshot(cx)).unwrap();
                        assert!(!encoded.contains("terminal-private"));
                        assert!(!encoded.contains(home.path().to_str().unwrap()));
                        ws.terminal
                            .update(cx, |term, _| term.tabs.sessions.confirm_close(id));
                    })
                })
                .unwrap();
            cx.run_until_parked();
            cx.simulate_keystrokes(window.into(), "s");
            cx.read(|cx| {
                assert_eq!(
                    view.read(cx).pages[0].editor.read(cx).value().to_string(),
                    "drafts"
                )
            });
        }
    }

    #[gpui::test]
    fn scratch_temporary_and_deleted_drafts_never_enter_the_account_file(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(900.), px(680.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            Root::new(view, w, cx)
        });
        handle
            .update(cx, |_, w, cx| {
                let ws = cx.new(|cx| Workspace::new(w, cx));
                ws.update(cx, |ws, cx| {
                    ws.pages[0]
                        .editor
                        .update(cx, |s, cx| s.set_value("local sample", w, cx));
                    ws.pages[NOTE]
                        .editor
                        .update(cx, |s, cx| s.set_value("local page", w, cx));
                    let scratch = serde_json::to_string(&ws.snapshot(cx)).unwrap();
                    assert!(scratch.contains("local sample") && scratch.contains("local page"));
                    ws.desktop.login = Some(Login {
                        user: "one".into(),
                        profile: Profile {
                            url: "https://example.invalid".into(),
                            auth: AuthConfig::Bearer {
                                token: "never serialize this".into(),
                            },
                            ..Default::default()
                        },
                    });
                    for name in ["private", "temporary", "removed", "ordinary"] {
                        let mut doc = Document::new(Page::chat(name), false, w, cx);
                        doc.existing = Some(format!("{name}-id"));
                        doc.options.temporary = name == "private";
                        doc.extra = serde_json::json!({"temporary":name=="temporary"});
                        doc.deleted = name == "removed";
                        doc.options.voice = true;
                        doc.editor
                            .update(cx, |s, cx| s.set_value(format!("{name}-text"), w, cx));
                        ws.pages.push(doc);
                    }
                    let snapshot = ws.snapshot(cx);
                    let data = serde_json::to_string(&snapshot).unwrap();
                    assert!(data.contains("ordinary-text"));
                    for bad in [
                        "never serialize this",
                        "local sample",
                        "local page",
                        "private-text",
                        "temporary-text",
                        "removed-text",
                    ] {
                        assert!(!data.contains(bad));
                    }
                    assert!(snapshot.pages.iter().all(|d| !d.choices.voice));
                })
            })
            .unwrap();
    }

    #[gpui::test]
    fn recovered_unsent_edit_preserves_both_drafts_without_resending(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.open_window(size(px(900.), px(680.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |ws, cx| {
                let d = &mut ws.pages[0];
                d.session = Some(Session::fixture());
                d.existing = Some("chat-id".into());
                d.options.files.push("original.csv".into());
                d.begin_send("first".into(), "first".into(), w, cx);
                let o = d.outgoing.as_mut().unwrap();
                o.progress(crate::live::Update::Uploaded("old-receipt".into()));
                o.fail("Request rejected");
                d.editor.update(cx, |e, cx| e.set_value("follow-up", w, cx));
                d.options.files.push("next.csv".into());
                d.edit_unsent(w, cx);
                d.editor.update(cx, |e, cx| e.set_value("revised", w, cx));
                let json = serde_json::to_string(&ws.snapshot(cx)).unwrap();
                assert!(!json.contains("old-receipt"));
                ws.pages[0].options.temporary = true;
                let temp = serde_json::to_string(&ws.snapshot(cx)).unwrap();
                assert!(!temp.contains("original.csv") && !temp.contains("next.csv"));
                ws.apply_snapshot(serde_json::from_str(&json).unwrap(), w, cx);
                let d = &mut ws.pages[0];
                assert!(d.editing_unsent() && !d.pending_send());
                assert_eq!(d.editor.read(cx).value().as_ref(), "revised");
                assert_eq!(d.options.files[0].name(), "original.csv");
                d.edit_unsent(w, cx);
                assert_eq!(d.editor.read(cx).value().as_ref(), "follow-up");
                assert_eq!(d.options.files[0].name(), "next.csv");
            });
            Root::new(view, w, cx)
        });
    }

    #[gpui::test]
    fn abandoned_empty_chats_are_not_restored(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.open_window(size(px(900.), px(680.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |ws, cx| {
                ws.open_chat(w, cx);
                let reachable = ws.nav.current();
                let mut keep = vec![reachable];
                let mut drop = vec![];
                for text in ["", "  ", "Keep me"] {
                    let i = ws.pages.len();
                    ws.pages
                        .push(Document::new(Page::chat("New chat"), false, w, cx));
                    ws.pages[i]
                        .editor
                        .update(cx, |s, cx| s.set_value(text, w, cx));
                    let list = if text.trim().is_empty() {
                        &mut drop
                    } else {
                        &mut keep
                    };
                    list.push(i);
                }
                let saved: Vec<_> = ws.snapshot(cx).pages.iter().map(|d| d.index).collect();
                assert!(keep.iter().all(|i| saved.contains(i)), "{saved:?}");
                assert!(!drop.iter().any(|i| saved.contains(i)), "{saved:?}");
            });
            Root::new(view, w, cx)
        });
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn restored_routes_do_not_reuse_chat_slots_or_submit_home_drafts(cx: &mut TestAppContext) {
    use gpui_component::Root;
    cx.update(gpui_component::init);
    let win = cx.open_window(size(px(960.), px(730.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        Root::new(view, w, cx)
    });
    win.update(cx, |_, w, cx| {
        let first = cx.new(|cx| Workspace::new(w, cx));
        let state = first.update(cx, |s, cx| {
            s.open_chat(w, cx);
            s.show_route(Route::Home, w, cx);
            s.pages[s.nav.current()]
                .editor
                .update(cx, |e, cx| e.set_value("still drafting", w, cx));
            s.show_route(Route::Mission, w, cx);
            s.show_route(Route::Library, w, cx);
            s.show_route(Route::Reviews, w, cx);
            s.show_route(Route::Settings, w, cx);
            s.hub
                .restore_reading_positions([("library-record".into(), -340)].into_iter().collect());
            s.hub.appearance.font = 2;
            s.hub.appearance.avatar = 1;
            s.hub.appearance.still = true;
            s.snapshot(cx)
        });
        let restored = cx.new(|cx| Workspace::new(w, cx));
        restored.update(cx, |s, cx| {
            assert!(s.apply_snapshot(state, w, cx));
            assert_eq!(s.hub.reading_positions().get("library-record"), Some(&-340));
            assert!(s.hub.appearance.still);
            assert_eq!(s.hub.appearance.font, 2);
            assert_eq!(s.hub.appearance.avatar, 1);
            for r in [
                Route::Settings,
                Route::Reviews,
                Route::Library,
                Route::Mission,
                Route::Home,
            ] {
                let page = &s.pages[s.nav.current()];
                assert_eq!(page.route, Some(r));
                assert!(page.session.is_none());
                if r == Route::Home {
                    assert_eq!(page.editor.read(cx).value().as_ref(), "still drafting")
                }
                s.nav.step(true)
            }
            assert_eq!(s.pages[s.nav.current()].route, None);
        })
    })
    .unwrap();
}

// Preserve the original workspace key for the first window. Additional
// windows restore separately and can never replace its encrypted drafts.
fn window_scope(scope: String, slot: u32) -> String {
    if slot == 0 {
        scope
    } else {
        format!("{scope}\0window-{slot}")
    }
}
impl Workspace {
    // Transfer only stable identifiers and user input. A session belongs to its
    // window, so subscribe to the same conversation without submitting a turn.
    fn receive_tab(
        &mut self,
        source: &Self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let page = source.nav.page(index);
        let d = &source.pages[page];
        if let Some(route) = d.route {
            if route != Route::Home || d.pasting != 0 {
                return Err("This view cannot move while preserving its state.");
            }
            let i = self.route_index(route, w, cx);
            let target = &mut self.pages[i];
            if target.pasting != 0
                || !target.editor.read(cx).value().is_empty()
                || !target.options.files.is_empty()
                || !target.options.context_refs.is_empty()
            {
                return Err("The destination already has a Home draft.");
            }
            let text = d.editor.read(cx).value().to_string();
            target.options = d.options.clone();
            target.editor.update(cx, |e, cx| e.set_value(text, w, cx));
            self.nav.open(i);
        } else if page == NOTE {
            if let Some(id) = source.movable_note(index)? {
                self.open_linked_note(id, None, true, w, cx);
                return Ok(());
            }
            self.nav.open(NOTE);
        } else if page == SPACES {
            self.transfer_space(source, index, w, cx)?;
        } else {
            if d.outgoing.as_ref().is_some_and(|o| !o.accepted()) {
                return Err("Resolve the unsent message before moving this chat.");
            }
            if d.deleted
                || d.pasting != 0
                || d.editing
                || (d.existing.is_none() && d.session.as_ref().is_some_and(|s| s.busy))
            {
                return Err(
                    "Finish the edit or wait for the conversation to start before moving this tab.",
                );
            }
            let i = if let Some(i) = self
                .pages
                .iter()
                .position(|p| d.existing.is_some() && p.existing == d.existing)
            {
                let old = &self.pages[i];
                if old.outgoing.is_some()
                    || !old.editor.read(cx).value().is_empty()
                    || !old.options.files.is_empty()
                    || !old.options.context_refs.is_empty()
                {
                    return Err(
                        "The other window has a draft in this chat. Both drafts were kept.",
                    );
                }
                i
            } else {
                self.pages
                    .push(Document::new(Page::chat(&d.page.title), false, w, cx));
                self.pages.len() - 1
            };
            let target = &mut self.pages[i];
            target.existing = d.existing.clone();
            target.space_id = d.space_id.clone();
            target.archived = d.archived;
            target.saved = d.saved;
            target.options = d.options.clone();
            target.options.voice = false;
            target.persona = d.persona.clone();
            if !d.scroll.at_end() {
                let top = d
                    .scroll
                    .state
                    .logical_scroll_top()
                    .item_ix
                    .saturating_sub(usize::from(d.more));
                target.jump = d.items.get(top).map(|m| m.id.clone());
            }
            let loaded = target.session.is_some();
            if !loaded {
                self.attach_chat(i, w, cx)
            }
            let text = d.editor.read(cx).value().to_string();
            self.pages[i]
                .editor
                .update(cx, |s, cx| s.set_value(text, w, cx));
            self.nav.open(i);
            if loaded {
                self.reveal_match(i, w, cx)
            }
        }
        self.focus_document(w, cx);
        if !self.flush_desktop(cx) {
            return Err("Couldn’t save the other window. The original tab is still open.");
        }
        Ok(())
    }
    pub(super) fn new_window(
        &self,
        index: Option<usize>,
        source_window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let transfer = index.map(|i| {
            (
                i,
                self.nav.note_slot(i),
                self.nav.page(i),
                self.desktop.scope.clone(),
            )
        });
        let (send, receive) = async_channel::bounded(1);

        let windows = self.desktop.windows.clone();
        let slot = (1..).find(|n| !windows.borrow().contains(n)).unwrap();
        windows.borrow_mut().insert(slot);
        let store = self.desktop.store.clone();
        let login = self.desktop.login.clone();
        let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
        let shared = windows.clone();
        let embedded = self.desktop.embedded;
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                #[cfg(target_os = "linux")]
                app_id: Some(linux::ID.to_owned()),
                window_min_size: Some(size(px(700.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(host::name().into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(19.))),
                }),
                ..Default::default()
            },
            move |w, cx| {
                let view = cx.new(|cx| {
                    let mut ws = Workspace::new(w, cx);
                    ws.desktop.windows = shared;
                    ws.desktop.embedded = embedded;
                    ws.desktop.slot = slot;
                    cx.on_release(|s, _| {
                        s.desktop.windows.borrow_mut().remove(&s.desktop.slot);
                    })
                    .detach();
                    if let Some(store) = store {
                        ws.resume_desktop(
                            Ok((store, if host::managed() { None } else { login })),
                            w,
                            cx,
                        );
                    }
                    #[cfg(target_os = "linux")]
                    {
                        if ws.desktop.store.is_none() {
                            ws.linux_close_check(w, cx);
                            ws.desktop.warning = Some("Unlock Secret Service to save drafts.");
                        }
                        ws.listen_linux(w, cx);
                    }
                    if host::managed() {
                        ws.attach_host(w, cx);
                    }
                    ws
                });
                let _ = send.try_send(view.clone());
                cx.new(|cx| gpui_component::Root::new(view, w, cx))
            },
        );
        cx.spawn_in(source_window, async move |this, cx| {
            let Ok(handle) = result.await else {
                windows.borrow_mut().remove(&slot);
                let _ = this.update_in(cx, |s, _, cx| {
                    s.desktop.warning = Some("Could not open a new window.");
                    cx.notify()
                });
                return;
            };
            let Some((index, key, page, scope)) = transfer else {
                return;
            };
            let Ok(dest) = receive.recv().await else {
                return;
            };
            let expected = scope
                .as_deref()
                .map(|v| window_scope(v.rsplit_once("\0window-").map_or(v, |x| x.0).into(), slot));
            for _ in 0..150 {
                let done = this.update_in(cx, |s, w, cx| {
                    if s.desktop.scope != scope
                        || index >= s.nav.len()
                        || s.nav.note_slot(index) != key
                        || s.nav.page(index) != page
                    {
                        return true;
                    }
                    let result = handle.update(cx, |_, w, cx| {
                        dest.update(cx, |target, cx| {
                            if target.desktop.scope != expected
                                || target.client.is_some() != s.client.is_some()
                            {
                                return None;
                            }
                            Some(target.receive_tab(s, index, w, cx))
                        })
                    });
                    match result {
                        Ok(None) => return false,
                        Ok(Some(Ok(()))) => {
                            if !matches!(page, NOTE | SPACES)
                                && matches!(s.pages[page].route, None | Some(Route::Home))
                            {
                                let d = &mut s.pages[page];
                                d.editor.update(cx, |e, cx| e.set_value("", w, cx));
                                d.options.files.clear();
                                d.options.context_refs.clear();
                            }
                            if page == SPACES
                                && let Some(id) = s.tab_space(index, cx).id
                                && let Some(i) = s.space_view.drafts.remove(&id)
                            {
                                let d = &mut s.pages[i];
                                d.editor.update(cx, |e, cx| e.set_value("", w, cx));
                                d.options = Default::default();
                            }
                            s.close(index, w, cx);
                            s.focus_document(w, cx);
                            if !s.flush_desktop(cx) {
                                s.desktop.warning =
                                    Some("Couldn’t save this window after moving the tab.")
                            }
                        }
                        Ok(Some(Err(e))) => s.desktop.warning = Some(e),
                        Err(_) => {
                            s.desktop.warning =
                                Some("Window closed. The original tab is still open.")
                        }
                    }
                    cx.notify();
                    true
                });
                if done.unwrap_or(true) {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let _ = this.update_in(cx, |s, _, cx| {
                s.desktop.warning =
                    Some("New window didn’t connect. The original tab is still open.");
                cx.notify()
            });
        })
        .detach();
    }
}
#[cfg(test)]
#[test]
fn window_drafts_do_not_share_a_storage_key() {
    assert_eq!(window_scope("profile".into(), 0), "profile");
    assert_ne!(
        window_scope("profile".into(), 0),
        window_scope("profile".into(), 1)
    );
    assert_ne!(
        window_scope("profile".into(), 1),
        window_scope("profile".into(), 2)
    );
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn pasted_images_are_scoped_to_the_encrypted_draft_and_retired_on_removal(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.), px(720.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        let path = std::env::temp_dir().join(format!(
            "vesper-clipboard-{}-{}",
            std::process::id(),
            jiff::Timestamp::now().as_nanosecond()
        ));
        std::fs::create_dir(&path).unwrap();
        ws.update(cx, |s, cx| {
            s.desktop.store = Some(Store::new(path.clone(), [42; 32]).unwrap());
            s.desktop.scope = Some("account".into());
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(3, 3)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let file = crate::live::Attachment::pasted(png.into_inner()).unwrap();
            let key = format!("account/clipboard/{}", file.name());
            s.pages[0].options.files.push(file);
            assert!(s.flush_desktop(cx));
            assert!(
                s.desktop
                    .store
                    .as_ref()
                    .unwrap()
                    .read(&key)
                    .unwrap()
                    .is_some()
            );
            s.pages[0].options.files.clear();
            assert!(s.restore_snapshot("account".into(), w, cx));
            assert!(matches!(
                &s.pages[0].options.files[..],
                [crate::live::Attachment::Paste { image: Some(_), .. }]
            ));
            s.pages[0].options.files.clear();
            assert!(s.flush_desktop(cx));
            assert!(
                s.desktop
                    .store
                    .as_ref()
                    .unwrap()
                    .read(&key)
                    .unwrap()
                    .is_none()
            );
        });
        std::fs::remove_dir_all(path).unwrap();
        gpui_component::Root::new(ws, w, cx)
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn move_tab_preserves_input_and_rejects_duplicate_drafts(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.), px(720.)), |w, cx| {
        let src = cx.new(|cx| Workspace::new(w, cx));
        let dst = cx.new(|cx| Workspace::new(w, cx));
        src.update(cx, |s, cx| {
            s.nav.select(0);
            s.pages[0].existing = Some("live-chat".into());
            s.pages[0]
                .editor
                .update(cx, |e, cx| e.set_value("first line\nsecond line", w, cx));
        });
        dst.update(cx, |s, cx| {
            src.update(cx, |source, cx| {
                s.receive_tab(source, 0, w, cx).unwrap();
                let i = s.nav.current();
                assert_eq!(s.pages[i].existing.as_deref(), Some("live-chat"));
                assert_eq!(
                    s.pages[i].editor.read(cx).value().as_ref(),
                    "first line\nsecond line"
                );
                assert!(s.receive_tab(source, 0, w, cx).is_err());
                assert_eq!(s.nav.current(), i);
            });
        });
        gpui_component::Root::new(dst, w, cx)
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn move_tab_clears_source_only_after_destination_is_ready(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut src = None;
    let handle = cx.open_window(size(px(960.), px(720.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        src = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let src = src.unwrap();
    handle
        .update(cx, |_, w, cx| {
            src.update(cx, |s, cx| {
                s.nav.select(0);
                s.pages[0]
                    .editor
                    .update(cx, |e, cx| e.set_value("transfer me", w, cx));
                s.new_window(Some(0), w, cx);
                assert_eq!(s.pages[0].editor.read(cx).value().as_ref(), "transfer me");
            })
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            assert_eq!(cx.windows().len(), 2);
            assert!(src.read(cx).pages[0].editor.read(cx).value().is_empty());
        })
        .unwrap();
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn home_move_preserves_draft(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.), px(720.)), |w, cx| {
        let src = cx.new(|cx| Workspace::new(w, cx));
        let dst = cx.new(|cx| Workspace::new(w, cx));
        src.update(cx, |s, cx| {
            s.show_route(Route::Home, w, cx);
            s.pages[s.nav.current()]
                .editor
                .update(cx, |e, cx| e.set_value("planned question", w, cx));
        });
        dst.update(cx, |s, cx| {
            src.update(cx, |source, cx| {
                s.receive_tab(source, source.nav.active(), w, cx).unwrap();
                assert!(s.route() == Some(Route::Home));
                assert_eq!(
                    s.pages[s.nav.current()].editor.read(cx).value().to_string(),
                    "planned question"
                );
                assert!(s.receive_tab(source, source.nav.active(), w, cx).is_err());
            });
        });
        gpui_component::Root::new(dst, w, cx)
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn space_window_transfer_and_duplicate_preserve_draft_scope(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (client, _drafts) = cx.update(crate::live::space_fixture);
    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            s.show_spaces(Some("work".into()), w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let index = ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let idx = s.nav.active();
            s.pages[s.composer_page()]
                .editor
                .update(cx, |e, cx| e.set_value("work draft", w, cx));
            let other = cx.new(|cx| Workspace::new(w, cx));
            other.update(cx, |t, cx| {
                t.client = s.client.clone();
                let r = t.receive_tab(s, idx, w, cx);
                r.unwrap();
                assert_eq!(t.space_view.id.as_deref(), Some("work"));
                let draft = t.space_view.drafts["work"];
                assert_eq!(
                    t.pages[draft].editor.read(cx).value().as_ref(),
                    "work draft"
                );
            });
            s.nav.open(SPACES);
            s.focus_document(w, cx);
            s.show_spaces(Some("home".into()), w, cx);
            idx
        })
    });
    ui.run_until_parked();
    assert_eq!(index, 0);
    let target = ui.debug_bounds("tab-0").unwrap().center();
    ui.simulate_click(target, Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = ws.read(cx);
        assert_eq!(s.nav.active(), index);
        assert_eq!(s.space_view.id.as_deref(), Some("work"));
        assert_eq!(s.pages[s.composer_page()].space_id.as_deref(), Some("work"));
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn screenshot_survives_host_cleanup(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (client, _drafts) = cx.update(crate::live::space_fixture);
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("capture.png");
    ::image::RgbaImage::new(20, 20).save(&path).unwrap();
    let mut restored_ws = None;
    cx.open_window(size(px(1200.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.desktop.store =
                Some(crate::desktop::Store::new(tmp.path().to_owned(), [63; 32]).unwrap());
            s.desktop.scope = Some("audit".into());
            s.client = Some(client);
            s.open_chat(w, cx);
            s.pages[s.nav.current()]
                .options
                .files
                .push(crate::live::Attachment::pasted(std::fs::read(&path).unwrap()).unwrap());
            let quit = s.safe_to_quit(cx);
            std::fs::remove_file(&path).unwrap();
            let other = cx.new(|cx| Workspace::new(w, cx));
            restored_ws = Some(other.clone());
            other.update(cx, |t, cx| {
                t.desktop.store = s.desktop.store.clone();
                t.client = s.client.clone();
                let r = t.restore_snapshot("audit".into(), w, cx);
                let d = &t.pages[t.nav.current()];
                assert!(quit && r);
                assert!(matches!(
                    d.options.files.first(),
                    Some(crate::live::Attachment::Paste { image: Some(_), .. })
                ));
            });
        });
        gpui_component::Root::new(ws, w, cx)
    });
    cx.run_until_parked();
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn composer_dispatches_commands_and_preserves_private_routes(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (client, drafts) = cx.update(crate::live::space_fixture);
    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, _| {
            s.client = Some(client);
            s.personas.push(
                serde_json::from_value(serde_json::json!({"id":"example","name":"Example"}))
                    .unwrap(),
            );
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    for (link, msg) in [
        ("/chat?temporary=1&persona=example", "sample"),
        ("/chat", "/stop"),
        ("/chat", "/aside test"),
        ("/chat", "/queue sample"),
        ("/chat", "/steer sample"),
        ("/chat", "/effort high"),
        ("/chat", "//aside test"),
        ("/chat", "/new"),
    ] {
        ui.update(|w, cx| ws.update(cx, |s, cx| s.hub_open(link, w, cx)));
        ui.run_until_parked();
        let q = drafts.try_recv().unwrap();
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.pages[s.composer_page()]
                    .editor
                    .update(cx, |e, cx| e.focus(w, cx))
            })
        });
        ui.simulate_input(msg);
        ui.run_until_parked();
        ui.simulate_keystrokes("enter");
        ui.run_until_parked();
        match msg {
            "/stop" | "/aside test" | "/effort high" | "/new" => assert!(q.is_empty(), "{msg}"),
            _ => {
                let crate::live::Intent::Send { text, options, .. } = q.try_recv().unwrap() else {
                    panic!("missing send")
                };
                assert_eq!(
                    text,
                    if msg.starts_with("//") {
                        "/aside test"
                    } else {
                        "sample"
                    }
                );
                if link.contains("temporary") {
                    assert!(options.temporary);
                    assert_eq!(options.persona.as_deref(), Some("example"));
                }
            }
        }
    }
    assert!(drafts.try_recv().is_ok());
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn restored_tabs_keep_detail_ids_and_chat_links_open_the_inspector(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(1200.),px(800.)), |w,cx| {
        let ws=cx.new(|cx|Workspace::new(w,cx));
        ws.update(cx,|s,cx|{
            s.desktop.legacy=Some(serde_json::json!({"paths":["/chat/not-loaded","/spaces/work","/apps/slides/deck-a","/apps/designs/plan-b","/workflows/flow","/sheets/book-a"],"active":1}));
            s.import_tabs(w,cx);
            s.focus_document(w,cx);
            assert_eq!(s.nav.len(),6);
            assert_eq!(s.pages[s.nav.page(0)].existing.as_deref(),Some("not-loaded"));
            assert_eq!(s.space_view.id.as_deref(),Some("work"));
            for (tab,kind,id) in [(2,hub::Destination::Slides,"deck-a"),(3,hub::Destination::Designs,"plan-b"),(5,hub::Destination::Sheets,"book-a")]{
                s.nav.select(tab);s.focus_document(w,cx);
                assert_eq!(s.selected(kind),id);
            }
            s.nav.open(s.nav.current());s.focus_document(w,cx);
            s.hub_open("/apps/sheets/two",w,cx);
            assert_eq!(s.selected(hub::Destination::Sheets),"two");
            s.nav.select(5);s.focus_document(w,cx);
            assert_eq!(s.selected(hub::Destination::Sheets),"book-a");
            s.hub_open("/chat/not-loaded?message=earlier&panel=outline",w,cx);
            assert!(s.inspector);
            assert_eq!(s.pages[s.nav.current()].jump.as_deref(),Some("earlier"));
        });
        gpui_component::Root::new(ws,w,cx)
    });
}
