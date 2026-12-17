use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

mod accounts;
mod connectors;
mod credentials;
mod oauth;
use oauth::{OAuth, sign_in_button};
mod repositories;
mod services;

#[derive(Default)]
pub(super) struct State {
    mailbox: Option<String>,
    repository: Option<String>,
    error: Option<String>,
}

fn heading(title: impl Into<SharedString>, action: Button) -> Div {
    pref_header(title).child(action.text_color(rgb(BLUE)))
}

fn detail(glyph: Glyph, title: &str, hint: impl Into<SharedString>) -> Div {
    row()
        .gap_3()
        .flex_1()
        .min_w(rems(10.))
        .child(hig::icon(glyph, MUTED, 18.))
        .child(setting(title, hint))
}

fn list_row(i: usize, height: f32) -> Div {
    pref_row()
        .min_h(px(height))
        .when(i > 0, |r| r.border_t_1().border_color(rgb(BORDER)))
}

fn caution_banner(title: &str, hint: impl Into<SharedString>, icon: Glyph, action: Button) -> Div {
    pref_group().bg(rgb(hig::CAUTION)).child(
        pref_row()
            .min_h(px(72.))
            .child(hig::icon(icon, hig::ORANGE, 18.))
            .child(setting(title, hint).min_w(rems(12.)))
            .child(pref_button(action)),
    )
}

fn stamp(raw: &str) -> String {
    let Ok(ts) = raw.parse::<jiff::Timestamp>() else {
        return "Never".into();
    };
    let local = ts.to_zoned(jiff::tz::TimeZone::system());
    let format = if local.date() == jiff::Zoned::now().date() {
        "Today, %-I:%M %p"
    } else {
        "%b %-d, %-I:%M %p"
    };
    local.strftime(format).to_string()
}

fn editor(page: &'static str, title: &'static str, cx: &Cx) -> Button {
    link(
        SharedString::from(format!("open-editor-{page}")),
        title,
        cx,
        move |s, _, cx| s.pref_editor(page, cx),
    )
    .text_color(rgb(BLUE))
    .disabled(!crate::shell::host::managed())
}

fn more(id: impl Into<ElementId>, name: &str) -> Button {
    button(id, "")
        .icon(Glyph::Ellipsis)
        .accessibility_label(format!("More actions for {name}"))
}

fn remove(name: String, path: String, cx: &Cx) -> impl Fn() -> PopupMenuItem + use<> {
    let owner = cx.weak_entity();
    move || {
        let (name, path, owner) = (name.clone(), path.clone(), owner.clone());
        PopupMenuItem::new("Remove…").on_click(move |_, _, cx| {
            let _ = owner.update(cx, |s, cx| {
                s.ask(
                    format!("Remove {name}? This affects the connected workspace."),
                    Method::DELETE,
                    path.clone(),
                    None,
                    cx,
                )
            });
        })
    }
}

impl Workspace {
    pub(super) fn integration_pane(&self, page: &'static str, cx: &Cx) -> Div {
        match page {
            "secrets" => self.provider_credentials(cx),
            "connectors" => self.integrations_settings(cx),
            "mail" => self.mail_settings(cx),
            "calendar" => self.calendar_settings(cx),
            "messaging-bridge" => self.bridge_settings(cx),
            "repositories" => self.repository_settings(cx),
            _ => unreachable!(),
        }
    }
}
