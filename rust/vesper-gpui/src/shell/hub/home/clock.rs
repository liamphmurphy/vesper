//! The desktop owns the clock. A remote or cached summary may describe a different day.
use super::*;
use jiff::Zoned;

pub(super) fn now() -> Zoned {
    #[cfg(feature = "snapshots")]
    if std::env::var_os("VESPER_GPUI_DAY").is_some() {
        return "2026-12-15T08:00[America/Los_Angeles]".parse().unwrap();
    }
    Zoned::now()
}

fn path(lens: &str, local: &Zoned) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("lens", lens)
        .append_pair("offset_seconds", &local.offset().seconds().to_string());
    if let Some(zone) = local.time_zone().iana_name() {
        query.append_pair("timezone", zone);
    }
    format!("home/summary?{}", query.finish())
}

impl Workspace {
    pub(in crate::shell::hub) fn refresh_home_summary(&mut self, w: &mut Window, cx: &mut Cx) {
        let mut last = now();
        self.fetch_hub("Home", path(self.hub.home.lens, &last), w, cx);
        if self.hub.home.clock.is_some() {
            return;
        }
        // Check for sleep, travel and daylight saving changes while Home stays open.
        // Refresh the agenda only on a change of hour, date or zone.
        self.hub.home.clock = Some(cx.spawn_in(w, async move |this, cx| {
            loop {
                let wait = 60 - last.second() as u64;
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(wait))
                    .await;
                let local = now();
                let keep = this.update_in(cx, |ws, w, cx| {
                    if ws.route() != Some(Route::Home) || ws.client.is_none() {
                        ws.hub.home.clock = None;
                        return false;
                    }
                    if local.date() != last.date()
                        || local.hour() != last.hour()
                        || local.offset() != last.offset()
                        || local.time_zone() != last.time_zone()
                    {
                        ws.fetch_hub("Home", path(ws.hub.home.lens, &local), w, cx);
                        cx.notify();
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
                last = local;
            }
        }));
    }
}

pub(super) fn welcome(now: &Zoned, name: &str, lens: &str, summary: &Value) -> (String, String) {
    let salutation = match (lens, now.hour()) {
        ("engineering", _) => "Ready to ship",
        (_, 4..=11) => "Good morning",
        (_, 12..=16) => "Good afternoon",
        _ => "Good evening",
    };
    let heading = match name.split_whitespace().next() {
        Some(first) if !name.trim().eq_ignore_ascii_case("local user") => {
            format!("{salutation}, {first}.")
        }
        _ => format!("{salutation}."),
    };
    let mut detail = string(&summary["greeting"], "tail");
    let event = &summary["next_event"];
    if lens == "engineering" && !detail.is_empty() {
        let runs = n(&summary["counts"], "active_runs");
        let queue = match runs {
            0 => "Queue is clear".into(),
            1 => "1 run active".into(),
            _ => format!("{runs} runs active"),
        };
        detail = format!("{queue}, {detail}");
    } else if let Ok(start) = field(event, "start_at").parse::<jiff::Timestamp>() {
        let time = start
            .to_zoned(now.time_zone().clone())
            .strftime("%-I:%M %p")
            .to_string();
        detail = format!("{} at {time} {detail}", field(event, "title"));
    } else if lens == "personal" && !detail.is_empty() {
        detail = format!("Clear schedule ahead, {detail}");
    }
    (heading, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pacific_morning_overrides_cached_utc_headline() {
        let local: Zoned = "2026-12-16T07:23[America/Los_Angeles]".parse().unwrap();
        let summary = json!({"greeting":{"headline":"Good afternoon, Liam.","tail":"is next."},
            "next_event":{"title":"Review","start_at":"2026-12-16T18:30:00Z"}});
        let (title, detail) = welcome(&local, "Liam Murphy", "all", &summary);
        assert_eq!(title, "Good morning, Liam.");
        assert_eq!(detail, "Review at 10:30 AM is next.");
        assert_eq!(
            path("all", &local),
            "home/summary?lens=all&offset_seconds=-28800&timezone=America%2FLos_Angeles"
        );
    }
}
