use super::*;

impl Workspace {
    pub(in crate::shell) fn document_title(&self, index: usize) -> String {
        let page = self.nav.page(index);
        if self.pages[page].route == Some(Route::Home) && self.in_app() {
            return self.app_name();
        }
        if page == NOTE && self.client.is_some() {
            let slot = self.nav.note_slot(index);
            let note = if slot == self.note_slot {
                Some(&self.knowledge)
            } else {
                self.parked_notes.get(&slot)
            };
            return note
                .and_then(|k| k.page["title"].as_str())
                .unwrap_or("Knowledge")
                .into();
        }
        self.pages[page].page.title.clone()
    }

    pub(in crate::shell) fn movable_note(
        &self,
        index: usize,
    ) -> Result<Option<String>, &'static str> {
        let slot = self.nav.note_slot(index);
        let note = if slot == self.note_slot {
            Some(&self.knowledge)
        } else {
            self.parked_notes.get(&slot)
        };
        if let Some(k) = note {
            if k.dirty || k.saving {
                return Err("Save the note before moving this tab.");
            }
            Ok(k.id.clone())
        } else if let Some(k) = self.restored_notes.get(&slot) {
            if k.draft.is_some() {
                return Err("Save the note before moving this tab.");
            }
            Ok(k.id.clone())
        } else {
            Ok(None)
        }
    }
    pub(in crate::shell) fn open_linked_note(
        &mut self,
        id: String,
        anchor: Option<String>,
        new_tab: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.client.is_none() {
            return;
        }
        if new_tab || self.nav.current() != NOTE {
            self.navigate_to(NOTE, new_tab, w, cx);
        }
        self.go_note(Destination::Page(id, anchor), w, cx);
    }

    pub(in crate::shell) fn switch_note_tab(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let slot = self.nav.note_slot(self.nav.active());
        if self.note_slot == slot {
            return;
        }
        let mut next = self
            .parked_notes
            .remove(&slot)
            .unwrap_or_else(|| Knowledge::new(w, cx));
        self.knowledge.dock_chat.invalidate();
        next.tree.data.preferences = self.knowledge.tree.data.preferences.clone();
        self.parked_notes
            .insert(self.note_slot, std::mem::replace(&mut self.knowledge, next));
        self.note_slot = slot;
        // Bound media and editor retention to open and recently closed tabs.
        // Never evict an unsaved draft or an outstanding save.
        self.parked_notes
            .retain(|key, k| self.nav.keeps_note(*key) || k.dirty || k.saving);
        self.restored_notes
            .retain(|key, k| self.nav.keeps_note(*key) || k.draft.is_some());
        if let Some(saved) = self.restored_notes.remove(&slot) {
            self.restore_note(saved, w, cx);
        }
        if self.knowledge.dirty {
            self.schedule_note_save(w, cx);
        }
        self.update_media_references(cx);
        self.update_link_brackets(cx);
        self.pages[NOTE].page.title = self.document_title(self.nav.active());
    }

    // Several requests may still be in flight when the user switches notes.
    // Deliver results to their owning editor, even when that tab is inactive.
    pub(in crate::shell) fn note_request(
        &self,
        method: Method,
        path: String,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<Value, &'static str>, &mut Window, &mut Context<Self>)
        + 'static,
    ) {
        let slot = self.note_slot;
        self.request(method, path, body, w, cx, move |ws, res, w, cx| {
            if slot == ws.note_slot {
                done(ws, res, w, cx);
                return;
            }
            let Some(parked) = ws.parked_notes.get_mut(&slot) else {
                return;
            };
            let active = ws.note_slot;
            let title = ws.pages[NOTE].page.title.clone();
            std::mem::swap(&mut ws.knowledge, parked);
            ws.note_slot = slot;
            done(ws, res, w, cx);
            ws.note_slot = active;
            ws.pages[NOTE].page.title = title;
            if let Some(parked) = ws.parked_notes.get_mut(&slot) {
                std::mem::swap(&mut ws.knowledge, parked);
            }
        });
    }
}
