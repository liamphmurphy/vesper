use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

pub(in crate::shell::hub) struct Moment {
    pub(in crate::shell::hub) author: Option<String>,
    pub(in crate::shell::hub) title: Entity<InputState>,
    pub(super) summary: Entity<InputState>,
    pub(super) adding: bool,
}
impl Moment {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            author: None,
            title: input("Moment title", w, cx),
            summary: input("What should this persona remember?", w, cx),
            adding: false,
        }
    }
    pub(super) fn reset(&mut self, w: &mut Window, cx: &mut Cx) {
        self.adding = false;
        self.title.update(cx, |s, cx| s.set_value("", w, cx));
        self.summary.update(cx, |s, cx| s.set_value("", w, cx));
    }
}
impl Workspace {
    pub(super) fn fridge_bar(&self, cx: &mut Cx) -> Div {
        let m = &self.hub.library.moment;
        let author = self
            .personas
            .iter()
            .find(|p| Some(&p.id) == m.author.as_ref());
        let owner = cx.weak_entity();
        let options = self.personas.clone();
        let picker = button(
            "fridge-persona",
            author
                .map_or("All personas", |p| p.name.as_str())
                .to_owned(),
        )
        .dropdown_menu(move |mut menu, _, _| {
            for (title, id) in std::iter::once(("All personas".into(), None))
                .chain(options.iter().map(|p| (p.name.clone(), Some(p.id.clone()))))
            {
                let owner = owner.clone();
                menu = menu.item(PopupMenuItem::new(title).on_click(move |_, w, cx| {
                    let _ = owner.update(cx, |s, cx| {
                        s.hub.library.moment.author = id.clone();
                        s.library_choose("moment", false, w, cx)
                    });
                }));
            }
            menu.scrollable(true)
        });
        let bar = row().child(label("Fridge")).child(picker).child(
            button("new-moment", if m.adding { "Cancel" } else { "Add moment" }).on_click(
                cx.listener(|s, _, w, cx| {
                    let m = &mut s.hub.library.moment;
                    m.adding = !m.adding;
                    if m.adding {
                        m.title.update(cx, |t, cx| t.focus(w, cx))
                    }
                    cx.notify()
                }),
            ),
        );
        let mut pane = stack().px_6().gap_2().child(bar);
        if m.adding {
            let caption = if author.is_some() {
                "Save moment"
            } else {
                "Choose a persona above"
            };
            pane = pane
                .child(Input::new(&m.title))
                .child(Input::new(&m.summary))
                .child(
                    button("store-moment", caption)
                        .primary()
                        .disabled(author.is_none() || self.hub.busy)
                        .on_click(cx.listener(|s, _, w, cx| s.save_moment(w, cx))),
                );
        }
        pane
    }
    pub(in crate::shell::hub) fn save_moment(&mut self, w: &mut Window, cx: &mut Cx) {
        let m = &self.hub.library.moment;
        let Some(id) = m.author.as_ref() else { return };
        let title = m.title.read(cx).value().trim().to_owned();
        let summary = m.summary.read(cx).value().trim().to_owned();
        if title.is_empty() || title.chars().count() > 200 || summary.chars().count() > 300 {
            self.hub.notice =
                Some("Enter a title of up to 200 characters and a summary of up to 300.".into());
            cx.notify();
            return;
        }
        let body = json!({"type":"moment", "persona_id":id, "title":title, "summary":summary});
        self.hub_write(Method::POST, "memories".into(), Some(body), w, cx);
    }
}
