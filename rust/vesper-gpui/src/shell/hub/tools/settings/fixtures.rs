//! In-memory examples for native Settings screenshots. No service calls or saved values.
#![cfg(feature = "snapshots")]
use super::*;

impl Workspace {
    pub(in crate::shell) fn settings_examples(&mut self, w: &mut Window, cx: &mut Cx) {
        if std::env::var_os("VESPER_GPUI_EMPTY").is_some() {
            return;
        }
        let search = std::env::var("VESPER_GPUI_PANE").as_deref() == Ok("search");
        let mut native = self.desktop.preferences.clone();
        native["appearance"]["palette"] = json!("dusk");
        let editor = std::env::var("VESPER_GPUI_PERSONA_EDITOR").unwrap_or_default();
        if editor == "large" {
            native["appearance"]["palette"] = json!("high-contrast");
        }
        if search || editor == "large" {
            native["appearance"]["textSize"] = json!("xxxlarge");
        }
        native["tray"]["enabled"] = json!(true);
        native["notifications"]["quietHours"] =
            json!({"enabled":true,"start":"22:00","end":"07:00"});
        native["quickCapture"]["enabled"] = json!(true);
        native["screenshot"]["enabled"] = json!(true);
        native["workspaces"]["editor"]["command"] = json!("nvim -p");
        native["stack"]["runnerSlots"] = json!(6);
        native["stack"]["vmMemoryGb"] = json!(12);
        native["memoryGB"] = json!(64);
        native["backups"]["export"] = json!({"enabled":true,"folder":"/Volumes/Archive/Vesper/Studio","everyHours":24,"keep":7});
        native["touchId"] = json!({"enabled":true,"scopes":{"run_approvals":false,"push_requests":true,"connector_approvals":false,"secret_approvals":true,"vm_capabilities":true}});
        native["updates"]["checkEnabled"] = json!(true);
        native["status"] = json!({
            "runningSlots":4,"runningMemory":8,"memoryPending":true,
            "lastExport":"Yesterday at 9:00 AM","lastExportPath":"/Volumes/Archive/Vesper/Studio","lastExportEncrypted":true,"lastExportSize":"2.4 GB","exportFailed":true,"failedAt":"9:00 AM",
            "version":"0.7.4","lastChecked":"Today at 9:42 AM","available":"0.7.5","updateStage":"Downloading Vesper 0.7.5","progress":0.64,"bytes":"96 of 150 MB"
        });
        self.desktop.embedded = true;
        self.apply_preferences(native, w, cx);
        self.account.server = "Studio".into();
        let data = &mut self.hub.data;
        data.insert("Profile",json!({"id":"owner","name":"Liam Murphy","initials":"LM","role_title":"Product engineering","avatar_url":"/api/v1/users/owner/avatar","emails":["liam@example.com","liam@studio.example"]}));
        data.insert(
            "Owner",
            json!({"claimed":true,"login":"liam","password_set":true}),
        );
        data.insert("Profiles", json!({"profiles":[]}));
        data.insert("Recall sources",json!({"sources":[
            {"label":"Knowledge","source_kind":"page","enabled":true,"local_only":true,"docs":76,"excluded_folders":["Private/"]},
            {"label":"Chats","source_kind":"chat","enabled":true,"local_only":false,"docs":21},
            {"label":"Mail","source_kind":"mail","enabled":false,"local_only":true,"docs":0,"excluded_folders":["Archive"]},
            {"label":"Calendar","source_kind":"calendar"}
        ]}));
        data.insert("Memory",json!({"memories":[{"id":"review","title":"Review preferences","type":"preference","summary":"Include the tests in the review.","space_name":"Engineering"}]}));
        data.insert("Personas",json!({"personas":[
            {"id":"a","name":"Judy","color":"#554780","is_default":true,"revision":1,"code_mode":true,"capabilities":{"code":false,"images":true},"custom_instructions":"Reviews code, explains decisions and checks results.","default_harness":"codex","default_model":"gpt-6","default_effort":"high","pr_gates":crate::shell::spaces::gate_preset("standard")},
            {"id":"b","name":"Iris","color":"#225852","tone":"Design","revision":1,"capabilities":{"images":true}},
            {"id":"c","name":"Milo","color":"#71442e","tone":"Research","revision":1,"capabilities":{"code":true}}
        ]}));
        let spaces = json!({"spaces":[
            {"id":"v","name":"Engineering","repo_count":2,"space_memory":true,"memory_count":34,"pr_gates":crate::shell::spaces::gate_preset("strict")},
            {"id":"d","name":"Design","repo_count":1,"space_memory":false,"memory_count":12,"pr_gates":crate::shell::spaces::gate_preset("standard")},
            {"id":"w","name":"Personal","repo_count":0,"space_memory":true,"memory_count":8,"pr_gates":crate::shell::spaces::gate_preset("off")},
            {"id":"r","name":"Research","repo_count":0,"pr_gates":crate::shell::spaces::gate_preset("standard")}
        ]});
        self.spaces = serde_json::from_value(spaces["spaces"].clone()).unwrap();
        for key in ["Settings spaces", "Setup spaces", "Lock spaces"] {
            data.insert(key, spaces.clone());
        }
        data.insert("Templates",json!({"templates":[
            {"id":"review-code","title":"Review changes","slug":"review","space_id":"v","persona_id":"a","body":"Review the changes in {{branch}} against main.\nList risks first and suggest a test for each one.\nFinish with any questions for the author."},
            {"id":"review-design","title":"Check design","slug":"review","space_id":"d","persona_id":"b","body":"Compare {{screen}} to the approved mockup.\nCheck keyboard navigation and large text.\nDescribe what you would change and why."},
            {"id":"brief","title":"Brief","slug":"brief","body":"Summarize the decisions in this conversation.\nList open questions and who can answer them."}
        ]}));
        data.insert("Credentials",json!({"key_configured":true,"harness_keys_required":true,"sign_in_available":true,
            "known":[{"name":"harness:openai","description":"Used by Judy and 2 other personas"},{"name":"harness:anthropic","description":"Required by the Release review workflow"},{"name":"harness:google","description":"Optional · No active workflows"}],
            "secrets":[{"id":"codex","name":"harness:openai"}]}));
        data.insert("API secrets",json!({"key_configured":true,"secrets":[
            {"id":"tracker","name":"ISSUE_TRACKER","space_id":"v","allowed_hosts":["api.example.com"]},
            {"id":"search","name":"WEB_SEARCH","allowed_hosts":["search.example.com"]}
        ]}));
        data.insert("Connectors",json!({
            "oauth_callback_url":"https://vesper.local/api/v1/connector-oauth/callback",
            "connectors":[
                {"id":"drive","revision":2,"name":"Drive","url":"https://drivemcp.googleapis.com/mcp/v1","auth_kind":"oauth","status":"connected","kind":"remote_http","persona_ids":["a"],"tools":[{"name":"list_documents","description":"Read documents","write":false,"policy":"allow"},{"name":"save_document","description":"Save a document","write":true,"policy":"ask"}]},
                {"id":"tracker","revision":1,"name":"Issue tracker","status":"error","kind":"desktop_stdio","last_error":"Could not connect to the local process.","tools":[{"name":"list_issues","policy":"ask"}]}
            ],
            "presets":[
                {"id":"github","name":"GitHub","url":"https://api.githubcopilot.com/mcp/","auth_kind":"token","auth_mode":"token","category":"dev","description":"Repositories, PRs, CI failures, issues, and code search.","oauth_client_required":false,"default_scopes":[],"suggested_wisp":{"title":"Watch failing PR checks","schedule":"Every 30 min","prompt":"Watch open PR checks"}},
                {"id":"notion","name":"Notion","url":"https://mcp.notion.com/mcp","auth_kind":"oauth","auth_mode":"dcr","category":"docs","description":"Search and update Notion docs, wikis, and databases.","oauth_client_required":false,"default_scopes":[],"suggested_wisp":{"title":"Daily digest of project specs","schedule":"Weekdays 9:00 AM","prompt":"Summarize updated specs"}},
                {"id":"linear","name":"Linear","url":"https://mcp.linear.app/mcp","alt_readonly_url":"https://mcp.linear.app/mcp/readonly","auth_kind":"oauth","auth_mode":"dcr","category":"planning","description":"Triage issues, inspect cycles, and draft status updates.","oauth_client_required":false,"default_scopes":[],"suggested_wisp":{"title":"Morning Linear triage","schedule":"Weekdays 8:30 AM","prompt":"Check urgent unowned Linear bugs"}}
            ]
        }));
        data.insert("Plugin hosts",json!({"hosts":[{"host_name":"Studio","platform":"macOS","online":true,"plugin_states":[{"id":"tracker"}]}]}));
        let primary = json!({"id":"personal","email":"liam@studio.example","provider":"icloud","is_primary":true,"enabled":true,"pending_triage_count":4,"dry_run":true,"last_synced_at":"2026-12-17T17:42:00Z","imap_host":"imap.example.com"});
        data.insert("Mail account", json!({"account":primary}));
        data.insert("Mailboxes",json!({"accounts":[primary,{"id":"support","email":"support@studio.example","provider":"imap","enabled":true,"dry_run":false,"imap_host":"imap.example.com"}]}));
        data.insert("Rules",json!({"rules":[
            {"name":"Receipts","match_field":"subject","match_value":"Receipt","action":"move","target_folder":"Finance","enabled":true},
            {"name":"Release notes","match_field":"subject","match_value":"Release","action":"keep","enabled":true},
            {"name":"Team mail","match_field":"from","match_value":"team@example.com","action":"keep","enabled":true}
        ]}));
        data.insert("Calendars",json!({"sources":[
            {"id":"personal","name":"Personal","kind":"apple","enabled":true,"read_only":false,"last_synced_at":"2026-12-17T17:42:00Z"},
            {"id":"team","name":"Team","kind":"caldav","enabled":true,"read_only":true,"last_synced_at":"2026-12-14T16:15:00Z","caldav_url":"https://calendar.example.com","last_error":"CalDAV needs a new password. Saved events are still available."},
            {"id":"holidays","name":"Holidays","kind":"apple","read_only":true,"enabled":false}
        ]}));
        data.insert("Bridge",json!({"config":{"enabled":true,"transport":"imessage","quiet_hours_enabled":true,"quiet_hours_start":"22:00","quiet_hours_end":"07:00","allowlisted_senders":["maya@example.com","+14155550149","iris@example.com"]},"transports":[{"name":"imessage","status":"Connected"}]}));
        data.insert("Sources",json!([{"kind":"organization","name":"studio"},{"kind":"repository","name":"liam/desktop"}]));
        data.insert("Presets",json!({"owners":[{"login":"studio","organization":true},{"login":"liam","organization":false}]}));
        data.insert("Repositories",json!([{"url":"https://github.com/studio/desktop","default_branch":"main"},{"url":"https://github.com/liam/desktop","default_branch":"main"},{"url":"https://github.com/studio/docs","default_branch":"release"}]));
        data.insert("Policies",json!({"policies":[
            {"repository":"https://github.com/studio/desktop","auto_push":false,"gate_storage":"repo"},
            {"repository":"https://github.com/liam/desktop","auto_push":true,"gate_storage":"vesper","gate_config":{"tests":true}}
        ]}));
        data.insert(
            "Backup encryption",
            json!({"enabled":true,"configured":true}),
        );
        data.insert(
            "Devices",
            json!({"enabled":true,"host_name":"Studio","devices":[
                {"id":"iphone","name":"Liam’s iPhone","last_used_at":"2026-12-17T17:42:00Z"},
                {"id":"test","name":"Test iPhone","last_used_at":"2026-12-09T00:15:00Z"}
            ]}),
        );
        let prefs = &mut self.hub.tools.prefs;
        if search {
            prefs.select("appearance");
            prefs
                .filter
                .update(cx, |input, cx| input.set_value("palette", w, cx));
            prefs.destination = Some("Palette".into());
            prefs.search_result = true;
            self.sidebar_open = false;
            self.overlay_sidebar = false;
            self.focus_palette(w, cx);
        } else {
            match prefs.page {
                "personas" if !editor.is_empty() => {
                    if editor == "large" {
                        self.hub.appearance.contrast = true;
                        self.hub.appearance.still = true;
                    }
                    self.resource_form("personas", json!({
                        "id":"sample","name":"Robin","color":"#8b1e3f","tone":"playful","revision":1,
                        "character_svg":r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="32" fill="currentColor"/><path d="M6 43 Q10 8 31 12 Q46 13 49 29 L60 33 L49 37 Q39 61 6 43" fill="#f5b671"/><circle cx="37" cy="25" r="4" fill="#312432"/><path d="M9 41 Q16 24 31 34 Q28 47 9 41" fill="#cd554c"/></svg>"##,
                        "custom_instructions":"You’re Robin. You’re warm, observant, and a little mischievous.\n\nHow you show up\n• Lead with curiosity. Ask one good question at a time.\n• Be playful when it fits. Know when to let a moment breathe.\n• Give an honest opinion, even if it means disagreeing.\n\nHow you write\nKeep it conversational. Use short paragraphs and specific details.\nSkip the pep talk unless I ask for one."
                    }), w, cx);
                    if let Some(form) = &mut self.hub.tools.form {
                        form.advanced = editor == "tools";
                        for (name, field) in &form.fields {
                            if let ("Instructions", Editor::Area(input)) = (*name, field) {
                                input.update(cx, |i, cx| i.focus(w, cx));
                            }
                        }
                    }
                    if editor == "full" {
                        self.toggle_instructions(w, cx);
                    }
                }
                "you" => prefs.personal.upload_error = Some("Image too large.".into()),
                "sign-in" => {
                    self.init_owner_fields(w, cx);
                    if let Some(fields) = &self.hub.tools.prefs.personal.fields {
                        for (field, length) in fields[1..].iter().zip([12, 11]) {
                            field.update(cx, |i, cx| i.set_value("x".repeat(length), w, cx));
                        }
                    }
                }
                "companion" => prefs.mac.revoke = Some("test".into()),
                "shortcuts" => {
                    prefs.recording = Some("screenshot.shortcut");
                    prefs.mac.conflict = mac::conflict(
                        &self.desktop.preferences,
                        "screenshot.shortcut",
                        "Alt+Shift+Space",
                    );
                }
                _ => {}
            }
        }
    }
}
