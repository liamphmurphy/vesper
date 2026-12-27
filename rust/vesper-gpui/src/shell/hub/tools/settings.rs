use super::*;
use crate::shell::style as hig;
mod access;
mod ui;
use ui::*;
mod boundaries;
mod compute;
mod desktop;
#[cfg(feature = "snapshots")]
mod fixtures;
mod integrations;
mod legacy;
mod mac;
mod models;
mod nav;
mod persona;
mod personal;
pub(in crate::shell) use models::shared_picker as model_picker;
pub(super) use persona::PersonaEditor;
mod privacy;
mod profile;
mod resources;
mod wisps;
mod workspace;
use vesper_client_shell::settings::route_resolver::{
    ShSetSettingsDestination, sh_set_route_matches_pane, sh_set_route_resolve,
};
mod services;
pub(super) struct Prefs {
    pub(super) page: &'static str,
    tabs: HashMap<&'static str, usize>,
    filters: HashMap<&'static str, Entity<InputState>>,
    expanded: [bool; 4],
    personal: personal::State,
    wisps: wisps::State,
    integrations: integrations::State,
    mac: mac::State,
    harness: Option<String>,
    memory_filter: usize,
    search_result: bool,
    destination: Option<String>,
    target: Option<ShSetSettingsDestination>,
    recording: Option<&'static str>,
    expanded_connector: Option<String>,
    filter: Entity<InputState>,
    search: Entity<InputState>,
}
#[cfg(target_os = "linux")]
const DESKTOP_GROUP: &str = "Linux App";
#[cfg(target_os = "macos")]
const DESKTOP_GROUP: &str = "Mac App";
/// Paths and groups follow the native settings navigation. Only fetch the selected section.
pub(super) const PANES: &[(&str, &str, &str)] = &[
    ("you", "You", "Personal"),
    ("appearance", "Appearance", ""),
    ("memory", "Memory", ""),
    ("prompt-templates", "Prompt Templates", ""),
    ("personas", "Personas", ""),
    ("wisps", "Wisps", ""),
    ("secrets", "Credentials & API Secrets", "Integrations"),
    ("connectors", "Connectors & Plugins", ""),
    ("mail", "Mail Butler", ""),
    ("calendar", "Calendar & Reminders", ""),
    ("messaging-bridge", "Messaging Bridge", ""),
    ("repositories", "Repositories", ""),
    ("workspace", "Workspace", "Workspace"),
    ("local-models", "Local & Offline Models", ""),
    ("runners", "Runners", ""),
    ("spaces", "Spaces", ""),
    ("sign-in", "Sign-in", ""),
    ("general", "General", DESKTOP_GROUP),
    ("notifications", "Notifications", ""),
    ("shortcuts", "Shortcuts", ""),
    ("files", "Files & Links", ""),
    ("workspaces", "Terminal & Editor", ""),
    ("power", "Power & Stack", ""),
    ("backups", "Backups", ""),
    ("security", "Security", ""),
    ("companion", "iPhone Companion", ""),
    ("updates", "Updates", ""),
];
impl Prefs {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            page: "you",
            tabs: HashMap::new(),
            filters: [
                ("memory", "Find a memory"),
                ("personas", "Find a persona"),
                ("prompt-templates", "Find a template"),
                ("connectors", "Find a connector"),
                ("repositories", "Find owner or repository"),
                ("messaging-bridge", "Find a name, email or phone number"),
                ("spaces", "Find a Space"),
                ("shortcuts", "Find a command"),
                ("secrets", "Find a credential"),
            ]
            .into_iter()
            .map(|(key, hint)| (key, search(hint, w, cx)))
            .collect(),
            expanded: [true, false, false, false],
            personal: Default::default(),
            wisps: Default::default(),
            integrations: Default::default(),
            mac: mac::State::new(w, cx),
            harness: None,
            memory_filter: 0,
            search_result: false,
            destination: None,
            target: None,
            recording: None,
            expanded_connector: None,
            filter: search("Search settings", w, cx),
            search: search("Filter list", w, cx),
        }
    }
    pub(super) fn select(&mut self, page: &str) {
        self.recording = None;
        if let Some(&(key, _, _)) = PANES
            .iter()
            .find(|(key, _, _)| key.replace('-', "") == page.to_lowercase().replace('-', ""))
        {
            if self.page != key {
                self.personal.leave();
                self.mac.reset();
                self.expanded = [false; 4];
            }
            self.expanded[nav::group_index(key)] = true;
            self.search_result = false;
            self.destination = None;
            self.target = None;
            if let Some(filter) = self.filters.get(key) {
                self.search = filter.clone()
            }
            self.page = key
        }
    }
    /// Opens the selected pane on tab `i`, for captures.
    #[cfg(feature = "snapshots")]
    pub(super) fn show_tab(&mut self, i: usize) {
        self.tabs.insert(self.page, i);
    }
    pub(super) fn keys(&self) -> Keys {
        let paths: &[(&str, &str)] = match self.page {
            "you" => &[("Profile", "me")],
            "wisps" => &[(wisps::ERRANDS, "wisps")],
            "memory" => &[
                ("Memory", "memories?limit=100"),
                ("Recall sources", "search/source-settings"),
                ("Memory insights", "memories/insights?status=open"),
            ],
            "prompt-templates" => &[("Templates", "prompt-templates"), ("Personas", "personas")],
            "spaces" => &[("Settings spaces", "chat-spaces")],
            "personas" => &[("Personas", "personas"), ("Models", "chat-models")],
            "secrets" => &[
                ("Credentials", "secrets"),
                ("API secrets", "api-secrets"),
                ("Personas", "personas"),
                ("Settings spaces", "chat-spaces"),
            ],
            "connectors" => &[
                ("Connectors", "connectors"),
                ("Plugin hosts", "desktop-plugins/hosts"),
                ("Personas", "personas"),
                ("Settings spaces", "chat-spaces"),
            ],
            "mail" => &[
                ("Mail account", "mail/account"),
                ("Rules", "mail/rules"),
                ("Mailboxes", "mail/accounts"),
            ],
            "calendar" => &[("Calendars", "calendar/sources")],
            "messaging-bridge" => &[("Bridge", "messaging-bridge/config")],
            "repositories" => &[
                ("Sources", "repositories/sources"),
                ("Presets", "repositories/presets"),
                ("Repositories", "repositories"),
                ("Policies", "repository-push-policies"),
            ],
            "workspace" => &[
                ("Runner", "runner"),
                ("Models", "chat-models"),
                ("Setup spaces", "chat-spaces"),
                ("Credentials", "secrets"),
                ("Image engine", "image-engine"),
                ("Media providers", "media/providers"),
                ("Features", "features"),
            ],
            "runners" if self.tabs.get("runners") == Some(&3) => &[("Placement", "runner-nodes")],
            "runners" if self.tabs.get("runners") == Some(&2) => &[
                ("Runner", "runner"),
                ("Models", "chat-models"),
                ("Runner environments", "runner/environment"),
                ("Runner storage", "runner/storage"),
                ("VM deps", "vm-deps/config"),
                ("Test environments", "runner/test-environments"),
            ],
            "runners" => &[("Runner", "runner"), ("Models", "chat-models")],
            "power" => &[("Runner", "runner")],
            "local-models" => &[
                ("Providers", "local-models/providers"),
                ("Locks", "local-models/privacy-locks"),
                ("Personas", "personas"),
                ("Lock spaces", "chat-spaces"),
            ],
            "sign-in" => &[("Owner", "auth/status"), ("Profiles", "auth-profiles")],
            "backups" => &[("Backup encryption", "instance/backup-encryption")],
            "companion" => &[("Devices", "companion/status")],
            _ => &[],
        };
        let mut keys: Keys = paths.iter().map(|&(k, path)| (k, path.into())).collect();
        if let Some(target) = &self.target {
            if let Some(id) = &target.memory_focus_id {
                keys.push(("Linked memory", format!("memories/{id}")));
            }
            if let Some(id) = &target.runner_run_id {
                keys.retain(|(key, _)| {
                    !matches!(
                        *key,
                        "Runner environments" | "Runner storage" | "VM deps" | "Test environments"
                    )
                });
                keys.push(("Run snapshot", format!("runner/environment?run_id={id}")));
            }
        }
        keys
    }
}
fn pane_icon(page: &str) -> Glyph {
    match page {
        "you" => Glyph::User,
        "appearance" => Glyph::Palette,
        "memory" => Glyph::Brain,
        "prompt-templates" => Glyph::FileText,
        "personas" => Glyph::Users,
        "wisps" => Glyph::Sparkles,
        "secrets" => Glyph::KeyRound,
        "connectors" => Glyph::Plug,
        "mail" => Glyph::Mail,
        "calendar" => Glyph::Calendar,
        "messaging-bridge" => Glyph::MessageSquare,
        "repositories" => Glyph::GitBranch,
        "workspace" => Glyph::Folder,
        "local-models" => Glyph::Cpu,
        "runners" => Glyph::Network,
        "spaces" => Glyph::Layers,
        "sign-in" => Glyph::CircleUser,
        "notifications" => Glyph::Bell,
        "shortcuts" => Glyph::Keyboard,
        "files" => Glyph::FileCode,
        "workspaces" => Glyph::SquareTerminal,
        "power" => Glyph::Battery,
        "backups" => Glyph::Database,
        "security" => Glyph::Shield,
        "companion" => Glyph::Smartphone,
        "updates" => Glyph::RefreshCw,
        _ => Glyph::Settings,
    }
}

fn toggle(
    name: &'static str,
    hint: &'static str,
    on: bool,
    cx: &Cx,
    change: impl Fn(&mut Workspace) + 'static,
) -> Div {
    pref_row()
        .child(setting(name, hint))
        .child(
            pref_switch(name, name, on).on_click(cx.listener(move |s, _, _, cx| {
                change(s);
                cx.notify()
            })),
        )
}
fn remove_button(i: usize, path: String, name: String, cx: &Cx) -> Button {
    link(("remove-setting", i), "Remove…", cx, move |s, _, cx| {
        s.ask(
            format!("Remove {name}? This affects the connected workspace."),
            Method::DELETE,
            path.clone(),
            None,
            cx,
        )
    })
    .text_color(rgb(RED))
}
impl Workspace {
    pub(super) fn settings_loaded(&mut self, key: &str, w: &mut Window, cx: &mut Cx) {
        let data = self.hub.data(key);
        match key {
            "Profile" => {
                self.update_chat_profile(&data.clone(), w, cx);
            }
            "Owner" => self.init_owner_fields(w, cx),
            "Models" => self.models = data.clone(),
            "Features" => self.set_features(&data.clone(), cx),
            "Personas" if data["personas"].is_array() => self.update_personas(&data.clone(), w, cx),
            "Repositories" if data.is_array() => {
                self.repos = data
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect()
            }
            _ => {}
        }
    }
    pub(super) fn setting_written(&mut self, path: &str, res: &Value, _: &mut Window, _: &mut Cx) {
        if path == "auth/setup" {
            self.hub.notice = Some("Owner password saved.".into());
        } else if path == "auth/password" {
            self.hub.notice =
                Some("Owner credentials updated. Other browsers have been signed out.".into());
        } else if let Some(key) = path.strip_prefix("features/") {
            if let Some(f) = array(res, "features").iter().find(|f| f["key"] == key) {
                self.hub.notice = Some(format!(
                    "{} is {}. Open chats catch up on their next message.",
                    field(f, "name"),
                    if f["enabled"] == true { "on" } else { "off" }
                ))
            }
        } else if path.ends_with("/test") || path.ends_with("/probe") {
            self.hub.notice = Some(
                if res["imap_ok"] == false
                    || res["carddav_ok"] == false
                    || res["ok"] == false
                    || res["status"] == "error"
                    || res["provider"]["status"] == "error"
                {
                    "Connection test failed"
                } else {
                    "Connection test completed"
                }
                .into(),
            )
        }
    }
    pub(super) fn settings_page(&mut self, page: &str, w: &mut Window, cx: &mut Cx) {
        self.hub.tools.prefs.select(page);
        if self.hub.tools.prefs.page == "general" {
            self.ensure_profiles_loaded();
        }
        self.choose_tool(Route::Settings, w, cx)
    }
    pub(in crate::shell::hub) fn settings_link(&mut self, href: &str, w: &mut Window, cx: &mut Cx) {
        let Some(target) = sh_set_route_resolve(href.into()) else {
            return;
        };
        let page = match href.split(['?', '#']).next() {
            Some("/settings/server") => "general",
            Some(p) if p.starts_with("/settings/") && target.pane == "you" => {
                p.trim_start_matches("/settings/")
            }
            _ => &target.pane,
        };
        if let Some(id) = target.space_id.as_deref().filter(|id| valid(id)) {
            self.manage_space(id.into(), w, cx);
            return;
        }
        if [
            &target.memory_focus_id,
            &target.persona_id,
            &target.runner_run_id,
            &target.secret_id,
            &target.space_id,
        ]
        .into_iter()
        .flatten()
        .any(|id| !valid(id))
        {
            self.hub.notice = Some("Invalid Settings destination.".into());
            cx.notify();
            return;
        }
        // Set the target before navigation so the first fetch uses the linked
        // record, even when the user was already in this pane.
        let prefs = &mut self.hub.tools.prefs;
        prefs.select(page);
        if let Some(id) = &target.persona_id {
            prefs.personal.persona = id.clone();
            prefs.personal.expanded = false;
            prefs.personal.gates = false;
            prefs
                .search
                .update(cx, |input, cx| input.set_value("", w, cx));
        }
        match prefs.page {
            "general" if href.split(['?', '#']).next() == Some("/settings/server") => {
                prefs.tabs.insert("general", 1);
            }
            "memory" if target.memory_focus_id.is_some() => {
                prefs.tabs.insert("memory", 1);
            }
            "workspace" if target.anchor.is_some() => {
                prefs.tabs.insert("workspace", 1);
            }
            "runners" if target.runner_run_id.is_some() => {
                prefs.tabs.insert("runners", 2);
            }
            "runners" if href == "/settings#runners" => {
                prefs.tabs.insert("runners", 0);
            }
            _ => {}
        }
        prefs.destination = Some(href.to_owned());
        prefs.target = Some(target);
        if prefs.page == "general" {
            self.ensure_profiles_loaded();
        }
        self.choose_tool(Route::Settings, w, cx);
    }
    fn matches_setting(&self, name: &str, cx: &App) -> bool {
        name.to_lowercase()
            .contains(&self.hub.tools.prefs.search.read(cx).value().to_lowercase())
    }
}

#[cfg(feature = "snapshots")]
pub(super) fn settings_fixture(data: &mut HashMap<&'static str, Value>) {
    data.insert("Runner",json!({
        "online":true,"busy":2,"slots":6,"queued":1,"max_concurrent_subagents":4,
        "subagent_tier_routing":true,"host_folder_workspaces":true,
        "effective_default_auto_rollover_tokens":250000,
        "subagent_tier_models":{"codex":{"deep":"gpt-6","fast":"mini"},"antigravity":{"standard":"retired"}},
        "runners":[{"id":"Studio","backend":"microvm","max_concurrent":8,"slot_limit":6,"running":2,"heartbeat_at":"2026-12-16T15:20:00Z"}]
    }));
    data.insert("Models",json!([
        {"harness":"claude-code","label":"Claude Code","available":true,"models":[{"id":"opus","label":"Opus"},{"id":"sonnet","label":"Sonnet"}]},
        {"harness":"codex","label":"Codex","available":true,"models":[{"id":"gpt-6","label":"GPT-6","efforts":["medium","high"]},{"id":"mini","label":"GPT Mini"}]},
        {"harness":"antigravity","label":"Antigravity","available":true,"models":[{"id":"gemini","label":"Gemini"}]}
    ]));
    data.insert("Features",json!({"features":[
        {"key":"reader","name":"Reader","description":"Highlights, margin notes and bookmarks on PDFs, articles and videos.","enabled":true},
        {"key":"learning","name":"Flashcards and Learn","description":"Flashcards with spaced-repetition review, and Learn courses.","enabled":false},
        {"key":"recorder","name":"Recorder","description":"Meeting and audio recordings, transcripts and live meeting notes.","enabled":true},
        {"key":"http","name":"HTTP Client","description":"Saved HTTP requests for trying out APIs.","enabled":false},
        {"key":"triggers","name":"Event triggers","description":"Start workflows when mail, the calendar, a recording or a webhook changes.","enabled":true},
        {"key":"folder_sync","name":"Folder sync","description":"Keep a folder on your Mac in sync with Knowledge.","enabled":false},
        {"key":"war_room","name":"War Room","description":"Blind position papers, a red-team round and a synthesis for a hard question.","enabled":false},
        {"key":"clusters","name":"Clusters","description":"Read-only snapshots of your Kubernetes clusters.","enabled":false},
        {"key":"evals","name":"Eval Studio","description":"Eval suites that compare prompts across harnesses and models.","enabled":true}
    ]}));
    data.insert("Connectors",json!({
        "oauth_callback_url":"https://vesper.local/api/v1/connector-oauth/callback",
        "connectors":[{"id":"drive","revision":2,"name":"Drive","url":"https://drivemcp.googleapis.com/mcp/v1","auth_kind":"oauth","status":"connected","kind":"remote_http","persona_ids":["a"],"tools":[
            {"name":"list_documents","description":"Read documents","write":false,"policy":"allow"},
            {"name":"save_document","description":"Write documents","write":true,"policy":"ask"}
        ]}],
        "presets":[
            {"id":"github","name":"GitHub","url":"https://api.githubcopilot.com/mcp/","auth_kind":"token","auth_mode":"token","category":"dev","description":"Repositories, PRs, CI failures, issues, and code search.","oauth_client_required":false,"default_scopes":[],"suggested_wisp":{"title":"Watch failing PR checks","schedule":"Every 30 min","prompt":"Watch open PR checks"}},
            {"id":"linear","name":"Linear","url":"https://mcp.linear.app/mcp","alt_readonly_url":"https://mcp.linear.app/mcp/readonly","auth_kind":"oauth","auth_mode":"dcr","category":"planning","description":"Triage issues, inspect cycles, and draft status updates.","oauth_client_required":false,"default_scopes":[],"suggested_wisp":{"title":"Morning Linear triage","schedule":"Weekdays 8:30 AM","prompt":"Check urgent unowned Linear bugs"}}
        ]
    }));
    data.insert("Recall sources",json!({"sources":[
        {"label":"Knowledge","source_kind":"page","enabled":true,"local_only":true,"docs":76,"excluded_folders":["Private/"]},
        {"label":"Mail","source_kind":"mail","enabled":false,"local_only":true,"docs":0},
        {"label":"Chats","source_kind":"chat","enabled":true,"local_only":false,"docs":21}
    ]}));
    data.insert("Image engine",json!({"engine":"auto","options":[{"engine":"codex","label":"Codex","available":true},{"engine":"gemini","label":"Gemini API","available":false}]}));
    data.insert("Media providers",json!({"providers":[{"id":"studio","label":"Studio","enabled":true,"available":true,"capabilities":["tts","music"]}],"defaults":{"tts":"studio"}}));
    let spaces =
        json!({"spaces":[{"id":"v","name":"Vesper","repo_count":2},{"id":"w","name":"Personal"}]});
    data.insert("Setup spaces", spaces.clone());
    data.insert("Lock spaces", spaces);
    data.insert("Credentials", json!({"secrets":[]}));
    data.insert(
        "Locks",
        json!({"spaces":[{"id":"w","name":"Personal","local_only":true}],"personas":[]}),
    );
    data.insert("Providers",json!({"providers":[{"id":"p","name":"Studio","kind":"ollama","base_url":"http://localhost:11434","enabled":true,"last_status":"ok","default_model":"qwen","discovered_models":[{"id":"qwen"},{"id":"gemma"}]}]}));
}

#[cfg(all(test, feature = "snapshots"))]
mod links;
