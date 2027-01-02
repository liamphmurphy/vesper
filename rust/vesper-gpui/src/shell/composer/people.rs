use super::*;

impl Workspace {
    pub(in crate::shell) fn update_personas(
        &mut self,
        data: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rows) = data["personas"]
            .as_array()
            .or_else(|| data["items"].as_array())
            .or_else(|| data.as_array())
        else {
            return;
        };
        self.default_persona = data["default_persona_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .or_else(|| rows.iter().find(|p| p["is_default"] == true)?["id"].as_str())
            .map(str::to_owned);
        // Keep hidden personas available to existing conversations and profiles.
        self.hidden_personas = rows
            .iter()
            .filter(|p| p["in_chat_list"] == false)
            .filter_map(|p| p["id"].as_str().map(str::to_owned))
            .collect();
        // Only the default persona has Persona Streams enabled by default;
        // others appear once the person opts them in.
        self.stream_enabled_personas = rows
            .iter()
            .filter(|p| {
                p["stream_enabled"]
                    .as_bool()
                    .unwrap_or(p["is_default"] == true)
            })
            .filter_map(|p| p["id"].as_str().map(str::to_owned))
            .collect();
        self.personas = rows
            .iter()
            .filter_map(|p| serde_json::from_value(p.clone()).ok())
            .collect();
        self.portraits = rows
            .iter()
            .filter_map(|p| {
                let name = p["name"].as_str()?;
                let svg = p["character_svg"].as_str().filter(|s| s.len() <= 32768);
                Some((
                    name.to_owned(),
                    serde_json::json!({"id":p["id"], "name":name, "color":p["color"], "character_svg":svg}),
                ))
            })
            .collect();
        self.refresh_dock(cx);
        for i in 0..self.pages.len() {
            if self.pages[i].session.is_some() || self.pages[i].existing.is_some() {
                let before = self.pages[i].speaker(self.account.demo);
                self.refresh_speaker(i, w, cx);
                let d = &mut self.pages[i];
                if !d.items.is_empty() && before != d.speaker(self.account.demo) {
                    d.rebuild();
                }
            }
        }
    }

    pub(in crate::shell) fn default_name(&self) -> &str {
        self.personas
            .iter()
            .find(|p| Some(&p.id) == self.default_persona.as_ref())
            .map(|p| p.name.as_str())
            .unwrap_or("Assistant")
    }

    pub(in crate::shell) fn refresh_speaker(
        &mut self,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let personal = self.personal_chat_view(i);
        let d = &mut self.pages[i];
        let space = self.space_view.get("space");
        let space_default = d
            .space_id
            .as_deref()
            .filter(|id| Some(*id) == space["id"].as_str())
            .and_then(|_| {
                space["persona_id"]
                    .as_str()
                    .or_else(|| space["persona"]["id"].as_str())
            });
        let name = |id: &str| {
            self.personas
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone())
        };
        d.fallback_persona = space_default
            .and_then(name)
            .or_else(|| self.default_persona.as_deref().and_then(name));
        if let Some(explicit) = d.options.persona.as_deref().and_then(name) {
            d.persona = Some(explicit);
        }
        let label = if d.editing {
            "Edit your message…".into()
        } else if d.session.as_ref().is_some_and(|s| s.busy) {
            let person = d.speaker(self.account.demo);
            match d.mode {
                Mode::Steer => format!("Guide {person}’s current reply…"),
                Mode::Aside => "Ask a separate question…".into(),
                Mode::Interrupt => format!("Stop and redirect {person}…"),
                Mode::Queue if personal => "Send a follow-up…".into(),
                _ => format!("What should {person} do next?"),
            }
        } else if personal && d.existing.is_some() {
            format!("Reply to {}…", d.speaker(self.account.demo))
        } else {
            format!("Message {}…", d.speaker(self.account.demo))
        };
        d.editor.update(cx, |s, cx| s.set_placeholder(label, w, cx));
    }
}
