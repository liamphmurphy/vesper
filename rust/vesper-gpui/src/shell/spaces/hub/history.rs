use super::*;
use vesper_client_shell::nav::api_date::sh_nav_parse_rfc3339;

fn people(chat: &Value) -> impl Iterator<Item = &Value> {
    std::iter::once(&chat["persona"])
        .chain(list(chat, "participants"))
        .filter(|p| !s(p, "id").is_empty())
}

pub(super) fn matches(chat: &Value, persona: &str, query: &str, title: &str) -> bool {
    let includes = persona.is_empty()
        || (persona == "none" && chat["persona"].is_null())
        || people(chat).any(|p| s(p, "id") == persona);
    if !includes {
        return false;
    }
    let status = status(chat);
    let mut fields = vec![title, s(chat, "preview"), status.as_str()];
    fields.extend(people(chat).map(|p| s(p, "name")));
    matches_query(query, &fields)
}

pub(super) fn bucket(chat: &Value, now: f64) -> &'static str {
    let date = chat["last_message_at"]
        .as_str()
        .unwrap_or_else(|| s(chat, "created_at"));
    let Some(epoch) = sh_nav_parse_rfc3339(date.to_owned()) else {
        return "Earlier";
    };
    bucket_at(epoch, now, jiff::tz::TimeZone::system())
}

fn bucket_at(epoch: f64, now: f64, zone: jiff::tz::TimeZone) -> &'static str {
    let date = |time: f64| {
        jiff::Timestamp::from_second(time.floor() as i64)
            .ok()
            .map(|t| t.to_zoned(zone.clone()).date())
    };
    let (Some(today), Some(sent)) = (date(now), date(epoch)) else {
        return "Earlier";
    };
    if sent >= today {
        "Today"
    } else if today.yesterday().ok() == Some(sent) {
        "Yesterday"
    } else if today
        .checked_sub(jiff::Span::new().days(7))
        .is_ok_and(|start| sent >= start)
    {
        "Previous 7 days"
    } else {
        "Earlier"
    }
}

impl Spaces {
    pub(super) fn history_people(&self, default_name: &str, cx: &mut Cx) -> Div {
        let rows = self.rows("chats");
        let mut personas: BTreeMap<_, _> = rows
            .iter()
            .flat_map(people)
            .map(|p| (s(p, "id"), s(p, "name")))
            .collect();
        if rows.iter().any(|c| c["persona"].is_null()) {
            personas.insert("none", default_name);
        }
        let mut choices: Vec<_> = personas.into_iter().collect();
        choices.sort_by_key(|(_, name)| name.to_lowercase());
        let mut bar = line();
        if choices.len() > 1 || self.get("history_persona").is_string() {
            bar = bar.child(div().text_xs().text_color(rgb(hig::SOFT)).child("Persona"));
            choices.insert(0, ("", "All personas"));
            for (id, name) in choices {
                let on = self.get("history_persona").as_str().unwrap_or_default() == id;
                let id = id.to_owned();
                bar = bar.child(
                    hig::quiet_filter_chip(
                        SharedString::from(format!("history-{id}")),
                        name.to_owned(),
                        on,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.space_view.data.insert("history_persona", json!(id));
                        cx.notify()
                    })),
                );
            }
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_includes_participants_and_handles_missing_last_message() {
        let chat =
            json!({"participants":[{"id":"p","name":"Sam"}],"created_at":"2026-12-01T12:00:00Z"});
        assert!(matches(&chat, "p", "sam design", "Design review"));
        assert!(matches(&chat, "none", "", ""));
        assert!(!matches(&chat, "other", "", ""));
        let now = sh_nav_parse_rfc3339("2026-12-02T08:00:00Z".into()).unwrap();
        let sent = sh_nav_parse_rfc3339("2026-12-01T12:00:00Z".into()).unwrap();
        assert_eq!(bucket_at(sent, now, jiff::tz::TimeZone::UTC), "Yesterday");
        assert_eq!(
            bucket_at(sent, now, jiff::tz::TimeZone::fixed(jiff::tz::offset(-9))),
            "Today"
        );
        assert_eq!(bucket(&chat, now + 8. * 86400.), "Earlier");
    }
}
