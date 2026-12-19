//! Inline Server Profiles management in Settings → General across macOS and Linux.
use super::*;
use crate::desktop::profiles::{
    self, BrowserPairingParams, OwnerLoginParams, PairingCodeParams, RemoteAuthEvent,
};
use std::sync::Arc;
use vesper_client_store::profiles::{
    CrProfileKind, CrProfileStore, CrServerProfile, cr_candidate_endpoints_for_profile,
    cr_validate_profile,
};

pub(super) struct ProfileState {
    store: Option<Arc<CrProfileStore>>,
    loaded: bool,
    pub(super) list: Vec<CrServerProfile>,
    pub(super) active_id: Option<String>,
    pub(super) adding: bool,
    pub(super) auth_tab: usize,
    name: Entity<InputState>,
    url: Entity<InputState>,
    device_name: Entity<InputState>,
    owner_login: Entity<InputState>,
    owner_password: Entity<InputState>,
    pairing_input: Entity<InputState>,
    tailscale_hosts: Entity<InputState>,
    contribute_runner: bool,
    runner_ac_only: bool,
    pairing_code: Option<String>,
    verify_url: Option<String>,
    pending_auth: Option<async_channel::Receiver<RemoteAuthEvent>>,
    busy_add: bool,
    busy_profile_id: Option<String>,
    confirm_remove: Option<String>,
    restart_needed: bool,
    status: Option<String>,
    error: Option<String>,
}

impl ProfileState {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        let default_dev = profiles::default_device_name();
        Self {
            store: None,
            loaded: false,
            list: Vec::new(),
            active_id: None,
            adding: false,
            auth_tab: 0,
            name: cx.new(|cx| {
                InputState::new(w, cx).placeholder("Profile Name (optional, e.g. Studio Server)")
            }),
            url: cx.new(|cx| InputState::new(w, cx).placeholder("https://vesper.tailnet.ts.net")),
            device_name: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("This device's name")
                    .default_value(default_dev)
            }),
            owner_login: cx.new(|cx| InputState::new(w, cx).placeholder("Owner username")),
            owner_password: cx.new(|cx| {
                InputState::new(w, cx)
                    .masked(true)
                    .placeholder("Owner password")
            }),
            pairing_input: cx.new(|cx| {
                InputState::new(w, cx).placeholder("vesper-pair://v1?data=… or vcp_… code")
            }),
            tailscale_hosts: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("vesper.tail123.ts.net, 100.64.0.10 (comma-separated)")
            }),
            contribute_runner: false,
            runner_ac_only: true,
            pairing_code: None,
            verify_url: None,
            pending_auth: None,
            busy_add: false,
            busy_profile_id: None,
            confirm_remove: None,
            restart_needed: false,
            status: None,
            error: None,
        }
    }

    pub(super) fn reset_transient(&mut self) {
        self.cancel_auth();
        self.confirm_remove = None;
        self.error = None;
    }

    fn cancel_auth(&mut self) {
        if let Some(rx) = self.pending_auth.take() {
            rx.close();
        }
        self.pairing_code = None;
        self.verify_url = None;
        self.busy_add = false;
    }

    fn ensure_store(&mut self, fallback_url: Option<&str>) {
        if self.store.is_none() && !self.loaded {
            self.loaded = true;
            #[cfg(feature = "snapshots")]
            let opened = CrProfileStore::open_in_memory().ok();
            #[cfg(not(feature = "snapshots"))]
            let opened = profiles::open_profile_store();
            if let Some(store) = opened {
                if cfg!(target_os = "macos") {
                    profiles::seed_embedded_profile(&store, fallback_url);
                }
                self.store = Some(store);
            }
        }
        self.reload();
    }

    pub(super) fn reload(&mut self) {
        let Some(store) = &self.store else {
            return;
        };
        self.list = store.list();
        self.active_id = store.active_profile_id();
    }

    #[cfg(all(test, feature = "snapshots"))]
    pub(super) fn inject_store(&mut self, store: Arc<CrProfileStore>) {
        self.store = Some(store);
        self.loaded = true;
        self.reload();
    }

    fn clear_add_inputs(&mut self, w: &mut Window, cx: &mut Cx) {
        for input in [
            &self.name,
            &self.url,
            &self.owner_login,
            &self.owner_password,
            &self.pairing_input,
            &self.tailscale_hosts,
        ] {
            input.update(cx, |s, cx| s.set_value("", w, cx));
        }
        self.contribute_runner = false;
        self.runner_ac_only = true;
        self.cancel_auth();
    }
}

fn kind_icon(kind: CrProfileKind) -> Glyph {
    match kind {
        CrProfileKind::EmbeddedMac => Glyph::Monitor,
        CrProfileKind::RemoteServer => Glyph::Network,
        CrProfileKind::PairedCompanion => Glyph::Link,
    }
}

fn badge(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .px_2()
        .py(px(2.))
        .rounded(px(6.))
        .bg(rgb(hig::SUNKEN))
        .border_1()
        .border_color(rgb(BORDER))
        .child(meta(text).text_color(rgb(color)))
}

impl Workspace {
    pub(in super::super) fn ensure_profiles_loaded(&mut self) {
        let fallback = (!self.account.server.is_empty()).then_some(self.account.server.as_str());
        self.hub.tools.prefs.mac.profiles.ensure_store(fallback);
    }

    pub(super) fn open_add_server_profile(&mut self, cx: &mut Cx) {
        self.ensure_profiles_loaded();
        let native = self.desktop.preferences.is_object();
        if native {
            self.set_pref_tab(1, cx);
        }
        let state = &mut self.hub.tools.prefs.mac.profiles;
        state.adding = true;
        state.error = None;
        state.status = None;
        cx.notify();
    }

    pub(in crate::shell) fn handle_profile_event(
        &mut self,
        event: &Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let state = &mut self.hub.tools.prefs.mac.profiles;
        state.busy_profile_id = None;
        state.busy_add = false;
        let ok = event["ok"] == true;
        if ok {
            if let Some(msg) = event["message"].as_str() {
                state.status = Some(msg.to_owned());
            }
            state.error = None;
            if event["op"].as_str() == Some("save") {
                state.adding = false;
                state.clear_add_inputs(w, cx);
            }
            if event["restartRequired"] == true {
                state.restart_needed = true;
            }
        } else if let Some(err) = event["error"].as_str() {
            state.error = Some(err.to_owned());
        }
        state.reload();
        cx.notify();
    }

    fn show_runner_contribution(&self) -> bool {
        cfg!(target_os = "macos") || self.desktop.preferences.is_object()
    }

    fn update_runner_contribution(
        &mut self,
        profile: CrServerProfile,
        contribute: bool,
        ac_only: bool,
        cx: &mut Cx,
    ) {
        let mut updated = profile;
        updated.contribute_local_runner = contribute;
        updated.runner_ac_only = ac_only;
        updated.updated_at_ms = jiff::Timestamp::now().as_millisecond();
        if let Err(err) = cr_validate_profile(updated.clone()) {
            self.hub.tools.prefs.mac.profiles.error = Some(err.to_string());
            cx.notify();
            return;
        }
        if host::managed() {
            self.preferences_request(
                json!({
                    "profile": {
                        "op": "runner",
                        "id": updated.id,
                        "contribute": contribute,
                        "acOnly": ac_only,
                    }
                }),
                cx,
            );
            return;
        }
        let state = &mut self.hub.tools.prefs.mac.profiles;
        if let Some(store) = &state.store {
            let is_current = state.active_id.as_deref() == Some(updated.id.as_str());
            match store.upsert(updated.clone(), is_current) {
                Ok(()) => {
                    state.reload();
                    state.status = Some(if contribute {
                        format!(
                            "Local runner contribution enabled{}.",
                            if ac_only { " (AC power only)" } else { "" }
                        )
                    } else {
                        format!("Local runner contribution paused for {}.", updated.name)
                    });
                    state.error = None;
                }
                Err(err) => {
                    state.error = Some(err.to_string());
                }
            }
        }
        cx.notify();
    }

    fn activate_profile(&mut self, profile: CrServerProfile, w: &mut Window, cx: &mut Cx) {
        let state = &mut self.hub.tools.prefs.mac.profiles;
        state.busy_profile_id = Some(profile.id.clone());
        state.error = None;
        state.status = None;
        state.confirm_remove = None;
        cx.notify();

        if host::managed() {
            self.preferences_request(json!({"profile": {"op": "activate", "id": profile.id}}), cx);
            return;
        }

        if profile.kind == CrProfileKind::EmbeddedMac {
            let state = &mut self.hub.tools.prefs.mac.profiles;
            if let Some(store) = &state.store {
                match store.select(profile.id.clone()) {
                    Ok(_) => {
                        state.reload();
                        state.status =
                            Some("Switched active profile to Embedded Local Mac.".into());
                        if self.desktop.preferences.is_object() {
                            state.restart_needed = true;
                        }
                    }
                    Err(err) => state.error = Some(err.to_string()),
                }
            }
            state.busy_profile_id = None;
            cx.notify();
            return;
        }

        let token = match crate::desktop::load_profile_token(&profile.id) {
            Ok(Some(t)) if !t.is_empty() => t,
            Ok(_) => {
                let state = &mut self.hub.tools.prefs.mac.profiles;
                state.busy_profile_id = None;
                state.error = Some(
                    "Saved device token is missing. Re-add this server profile to sign in again."
                        .into(),
                );
                cx.notify();
                return;
            }
            Err(err) => {
                let state = &mut self.hub.tools.prefs.mac.profiles;
                state.busy_profile_id = None;
                state.error = Some(err.to_owned());
                cx.notify();
                return;
            }
        };

        let probe_rx = profiles::probe_profile_endpoint(profile.clone(), token.clone());
        cx.spawn_in(w, async move |this, cx| {
            let result = probe_rx
                .recv()
                .await
                .unwrap_or_else(|_| Err("Health check cancelled.".into()));
            let _ = this.update_in(cx, |s, w, cx| {
                let state = &mut s.hub.tools.prefs.mac.profiles;
                state.busy_profile_id = None;
                match result {
                    Ok(endpoint) => {
                        if let Some(store) = &state.store
                            && let Err(err) = store.select(profile.id.clone())
                        {
                            state.error = Some(err.to_string());
                            cx.notify();
                            return;
                        }
                        state.reload();
                        state.status =
                            Some(format!("Connected to {} via {endpoint}.", profile.name));
                        state.error = None;
                        let transport = profiles::profile_to_transport(&profile, endpoint, token);
                        s.switch_server_profile(transport, w, cx);
                    }
                    Err(err) => {
                        state.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_remove_profile(&mut self, profile: CrServerProfile, cx: &mut Cx) {
        self.hub.tools.prefs.mac.profiles.confirm_remove = None;
        if profile.kind == CrProfileKind::EmbeddedMac {
            return;
        }
        if host::managed() {
            self.preferences_request(json!({"profile": {"op": "remove", "id": profile.id}}), cx);
            return;
        }
        let state = &mut self.hub.tools.prefs.mac.profiles;
        let was_active = state.active_id.as_deref() == Some(profile.id.as_str());
        if let Some(store) = &state.store {
            if let Err(err) = store.remove(profile.id.clone()) {
                state.error = Some(err.to_string());
                cx.notify();
                return;
            }
            let _ = crate::desktop::delete_profile_token(&profile.id);
            if was_active
                && let Some(embedded) = store
                    .list()
                    .into_iter()
                    .find(|p| p.kind == CrProfileKind::EmbeddedMac)
            {
                let _ = store.select(embedded.id);
            }
            state.reload();
            state.status = Some(if was_active {
                if self.desktop.preferences.is_object() {
                    state.restart_needed = true;
                }
                format!("Removed profile “{}”.", profile.name)
            } else {
                format!("Removed profile “{}”.", profile.name)
            });
            state.error = None;
        }
        cx.notify();
    }

    fn start_remote_auth(
        &mut self,
        rx: async_channel::Receiver<RemoteAuthEvent>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let state = &mut self.hub.tools.prefs.mac.profiles;
        state.cancel_auth();
        state.pending_auth = Some(rx.clone());
        state.busy_add = true;
        state.error = None;
        state.status = None;
        cx.notify();

        cx.spawn_in(w, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let done = this.update_in(cx, |s, w, cx| {
                    let same = s
                        .hub
                        .tools
                        .prefs
                        .mac
                        .profiles
                        .pending_auth
                        .as_ref()
                        .is_some_and(|cur| cur.same_channel(&rx));
                    if !same {
                        return true;
                    }
                    match event {
                        RemoteAuthEvent::Verify { code, verify_url } => {
                            let state = &mut s.hub.tools.prefs.mac.profiles;
                            state.pairing_code = Some(code);
                            state.verify_url = Some(verify_url.clone());
                            state.busy_add = false;
                            cx.open_url(&verify_url);
                            cx.notify();
                            return false;
                        }
                        RemoteAuthEvent::Approved {
                            profile,
                            token,
                            endpoint,
                        } => {
                            s.finalize_added_profile(*profile, token, endpoint, w, cx);
                        }
                        RemoteAuthEvent::Failed(err) => {
                            let state = &mut s.hub.tools.prefs.mac.profiles;
                            state.cancel_auth();
                            state.error = Some(err);
                            cx.notify();
                        }
                    }
                    true
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    fn finalize_added_profile(
        &mut self,
        profile: CrServerProfile,
        token: String,
        endpoint: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.hub.tools.prefs.mac.profiles.cancel_auth();
        if host::managed() {
            let Ok(profile_json) = serde_json::to_value(&profile) else {
                self.hub.tools.prefs.mac.profiles.error =
                    Some("Could not serialize server profile.".into());
                cx.notify();
                return;
            };
            self.hub.tools.prefs.mac.profiles.busy_add = true;
            self.preferences_request(
                json!({
                    "profile": {
                        "op": "save",
                        "profile": profile_json,
                        "token": token,
                        "setActive": true,
                    }
                }),
                cx,
            );
            cx.notify();
            return;
        }

        if let Err(err) = cr_validate_profile(profile.clone()) {
            self.hub.tools.prefs.mac.profiles.error = Some(err.to_string());
            cx.notify();
            return;
        }
        if let Err(err) = crate::desktop::save_profile_token(&profile.id, &token) {
            self.hub.tools.prefs.mac.profiles.error = Some(err.to_owned());
            cx.notify();
            return;
        }
        let state = &mut self.hub.tools.prefs.mac.profiles;
        if let Some(store) = &state.store
            && let Err(err) = store.upsert(profile.clone(), true)
        {
            state.error = Some(err.to_string());
            cx.notify();
            return;
        }
        state.reload();
        state.adding = false;
        state.clear_add_inputs(w, cx);
        state.status = Some(format!("Connected profile “{}”.", profile.name));
        state.error = None;
        if self.desktop.preferences.is_object() {
            state.restart_needed = true;
        } else {
            let transport = profiles::profile_to_transport(&profile, endpoint, token);
            self.switch_server_profile(transport, w, cx);
        }
        cx.notify();
    }

    fn submit_owner_login(&mut self, w: &mut Window, cx: &mut Cx) {
        let state = &self.hub.tools.prefs.mac.profiles;
        let params = OwnerLoginParams {
            profile_name: state.name.read(cx).value().to_string(),
            server_url: state.url.read(cx).value().to_string(),
            device_name: state.device_name.read(cx).value().to_string(),
            login: state.owner_login.read(cx).value().to_string(),
            password: state.owner_password.read(cx).value().to_string(),
            tailscale_hosts: profiles::parse_tailscale_hosts(
                state.tailscale_hosts.read(cx).value().as_ref(),
            ),
            contribute_local_runner: state.contribute_runner,
            runner_ac_only: state.runner_ac_only,
        };
        let rx = profiles::exchange_owner_login(params);
        self.start_remote_auth(rx, w, cx);
    }

    fn submit_browser_pairing(&mut self, w: &mut Window, cx: &mut Cx) {
        let state = &self.hub.tools.prefs.mac.profiles;
        let params = BrowserPairingParams {
            profile_name: state.name.read(cx).value().to_string(),
            server_url: state.url.read(cx).value().to_string(),
            device_name: state.device_name.read(cx).value().to_string(),
            tailscale_hosts: profiles::parse_tailscale_hosts(
                state.tailscale_hosts.read(cx).value().as_ref(),
            ),
            contribute_local_runner: state.contribute_runner,
            runner_ac_only: state.runner_ac_only,
        };
        let rx = profiles::start_browser_pairing(params);
        self.start_remote_auth(rx, w, cx);
    }

    fn submit_pairing_code(&mut self, w: &mut Window, cx: &mut Cx) {
        let state = &self.hub.tools.prefs.mac.profiles;
        let params = PairingCodeParams {
            profile_name: state.name.read(cx).value().to_string(),
            server_url: state.url.read(cx).value().to_string(),
            device_name: state.device_name.read(cx).value().to_string(),
            pairing_input: state.pairing_input.read(cx).value().to_string(),
            tailscale_hosts: profiles::parse_tailscale_hosts(
                state.tailscale_hosts.read(cx).value().as_ref(),
            ),
            contribute_local_runner: state.contribute_runner,
            runner_ac_only: state.runner_ac_only,
        };
        let rx = profiles::redeem_pairing(params);
        self.start_remote_auth(rx, w, cx);
    }

    pub(in super::super) fn server_profiles_section(&self, cx: &Cx) -> Div {
        let state = &self.hub.tools.prefs.mac.profiles;
        let profiles_list = &state.list;
        let active = state
            .active_id
            .as_deref()
            .and_then(|id| profiles_list.iter().find(|p| p.id == id))
            .or_else(|| {
                profiles_list
                    .iter()
                    .find(|p| p.kind == CrProfileKind::EmbeddedMac)
            })
            .or_else(|| profiles_list.first());

        let mut body = stack().gap_5().w_full();

        if state.restart_needed {
            body = body.child(
                pref_group().bg(rgb(hig::CAUTION)).child(
                    pref_row()
                        .py_4()
                        .child(hig::icon(Glyph::RefreshCw, GOLD, 18.))
                        .child(setting(
                            "Restart Vesper to switch servers",
                            "Your selection is saved. Open windows stay on the current server until you restart.",
                        ))
                        .child(
                            row()
                                .gap_2()
                                .child(
                                    pref_button(link("restart-later", "Later", cx, |s, _, cx| {
                                        s.hub.tools.prefs.mac.profiles.restart_needed = false;
                                        cx.notify();
                                    }))
                                    .debug_selector(|| "profile-restart-later".into()),
                                )
                                .child(
                                    link("restart-now", "Restart Vesper", cx, |s, _, cx| {
                                        if s.safe_to_quit(cx) {
                                            cx.restart();
                                        }
                                    })
                                    .primary()
                                    .debug_selector(|| "profile-restart-now".into()),
                                ),
                        ),
                ),
            );
        }

        if state.adding {
            body = body.child(self.add_remote_server_card(cx));
        }

        // Active Server Connection card
        let active_card = if let Some(active_profile) = active {
            self.active_profile_card(active_profile, cx)
        } else {
            let current = if !self.account.server.is_empty() {
                self.account.server.clone()
            } else {
                "Not connected to a server".into()
            };
            section(
                "Server connection",
                group([option(Some(Glyph::Network), "Current server", &current)]),
            )
        };
        body = body.child(active_card);

        // Saved profiles list (show whenever multiple profiles exist or any removable remote profile is present)
        if profiles_list.len() > 1
            || profiles_list
                .iter()
                .any(|p| p.kind != CrProfileKind::EmbeddedMac)
        {
            let active_id = active.map(|p| p.id.as_str());
            let rows = profiles_list.iter().enumerate().map(|(i, profile)| {
                self.saved_profile_row(i, profile, active_id == Some(profile.id.as_str()), cx)
            });
            body = body.child(section("Saved profiles", group(rows)));
        }

        // Actions bar
        let mut actions = row().flex_wrap().gap_3();
        if !state.adding {
            actions = actions.child(
                pref_button(
                    link(
                        "add-remote-server",
                        "Add remote server…",
                        cx,
                        |s, _, cx| s.open_add_server_profile(cx),
                    )
                    .icon(Glyph::Plus),
                )
                .debug_selector(|| "profile-add-open".into()),
            );
        }
        if let Some(active_profile) = active
            && active_profile.kind != CrProfileKind::EmbeddedMac
            && let Some(embedded) = profiles_list
                .iter()
                .find(|p| p.kind == CrProfileKind::EmbeddedMac)
                .cloned()
        {
            actions = actions.child(
                pref_button(link(
                    "switch-embedded-mac",
                    "Switch to Embedded Local Mac",
                    cx,
                    move |s, w, cx| s.activate_profile(embedded.clone(), w, cx),
                ))
                .disabled(state.busy_profile_id.is_some())
                .debug_selector(|| "profile-switch-embedded".into()),
            );
        }
        body = body.child(actions);

        if let Some(status) = &state.status {
            body = body.child(pref_hint(status.clone(), GREEN));
        }
        if let Some(error) = &state.error {
            body = body.child(pref_hint(error.clone(), RED));
        }

        body
    }

    fn active_profile_card(&self, profile: &CrServerProfile, cx: &Cx) -> Div {
        let candidates = cr_candidate_endpoints_for_profile(profile.clone(), vec![]);
        let primary = candidates
            .first()
            .map(|c| c.url.clone())
            .filter(|u| !u.is_empty())
            .or_else(|| (!profile.url.is_empty()).then(|| profile.url.clone()));

        let mut badges = row()
            .flex_wrap()
            .gap_2()
            .child(hig::icon(kind_icon(profile.kind), BLUE, 18.))
            .child(label(profile.name.clone()).font_weight(FontWeight::SEMIBOLD))
            .child(badge(
                profiles::topology_label(profile.kind),
                if profile.kind == CrProfileKind::EmbeddedMac {
                    MUTED
                } else {
                    BLUE
                },
            ));
        if profiles::uses_tailscale(profile) {
            badges = badges.child(badge("Tailscale", GREEN));
        }
        badges = badges
            .child(div().flex_1())
            .child(pref_status("Active", GREEN));

        let mut summary = stack().px_5().py_4().gap_2().child(badges);
        if let Some(url) = primary {
            summary = summary.child(meta(url));
        }
        if !profile.tailscale_hosts.is_empty() {
            summary = summary.child(meta(format!(
                "Tailscale failover: {}",
                profile.tailscale_hosts.join(", ")
            )));
        }

        let mut items = vec![summary];

        if profile.kind == CrProfileKind::RemoteServer && self.show_runner_contribution() {
            let p_contrib = profile.clone();
            items.push(
                option(
                    Some(Glyph::Cpu),
                    "Contribute this Mac’s local runner",
                    "Runs this server’s turns on this Mac, in a microVM or on the host, as each chat’s execution chooses. Connects outbound; nothing listens.",
                )
                .child(
                    pref_switch(
                        "profile-contribute-runner",
                        "Contribute this Mac’s local runner",
                        profile.contribute_local_runner,
                    )
                    .debug_selector(|| "profile-contribute-runner".into())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.update_runner_contribution(
                            p_contrib.clone(),
                            !p_contrib.contribute_local_runner,
                            p_contrib.runner_ac_only,
                            cx,
                        );
                    })),
                ),
            );

            if profile.contribute_local_runner {
                let p_ac = profile.clone();
                let mut ac_row = stack().child(
                    option(
                        Some(Glyph::Battery),
                        "Pause contributed local runner on battery (AC power only)",
                        "",
                    )
                    .child(
                        pref_switch(
                            "profile-runner-ac-only",
                            "Pause contributed local runner on battery",
                            profile.runner_ac_only,
                        )
                        .debug_selector(|| "profile-runner-ac-only".into())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.update_runner_contribution(
                                p_ac.clone(),
                                p_ac.contribute_local_runner,
                                !p_ac.runner_ac_only,
                                cx,
                            );
                        })),
                    ),
                );

                let runner_status = &self.desktop.preferences["status"]["contributedRunner"];
                if runner_status["profileId"].as_str() == Some(profile.id.as_str()) {
                    for (text, color) in
                        contributed_runner_status_lines(runner_status, &profile.name)
                    {
                        ac_row = ac_row.child(div().px_5().pb_3().child(pref_hint(text, color)));
                    }
                }
                items.push(ac_row);
            }
        }

        section("Server connection", group(items))
    }

    fn saved_profile_row(
        &self,
        index: usize,
        profile: &CrServerProfile,
        is_active: bool,
        cx: &Cx,
    ) -> Div {
        let state = &self.hub.tools.prefs.mac.profiles;
        let confirming = state.confirm_remove.as_deref() == Some(profile.id.as_str());
        let busy = state.busy_profile_id.is_some();
        let connecting = state.busy_profile_id.as_deref() == Some(profile.id.as_str());

        let mut header = row()
            .flex_wrap()
            .gap_2()
            .child(label(profile.name.clone()).font_weight(FontWeight::MEDIUM))
            .child(badge(profiles::topology_label(profile.kind), MUTED));
        if profiles::uses_tailscale(profile) {
            header = header.child(badge("Tailscale", MUTED));
        }
        if profile.contribute_local_runner {
            header = header.child(badge(
                if profile.runner_ac_only {
                    "Local Runner (AC)"
                } else {
                    "Local Runner"
                },
                BLUE,
            ));
        }

        let subtitle = profiles::endpoint_summary(profile);
        let info = stack()
            .flex_1()
            .min_w(rems(10.))
            .gap_1()
            .child(header)
            .when(!subtitle.is_empty(), |s| s.child(meta(subtitle)));

        let mut main_row = pref_row().child(info);
        if is_active {
            main_row = main_row.child(meta("Current"));
        } else {
            let target = profile.clone();
            let id_sel = profile.id.clone();
            main_row = main_row.child(
                pref_button(link(
                    ("profile-use", index),
                    if connecting {
                        "Connecting…"
                    } else {
                        "Use profile"
                    },
                    cx,
                    move |s, w, cx| s.activate_profile(target.clone(), w, cx),
                ))
                .disabled(busy)
                .debug_selector(move || format!("profile-use-{id_sel}")),
            );
        }

        if profile.kind != CrProfileKind::EmbeddedMac && !confirming {
            let pid = profile.id.clone();
            let id_sel = profile.id.clone();
            main_row = main_row.child(
                link(
                    ("profile-remove", index),
                    "Remove…",
                    cx,
                    move |s, _, cx| {
                        s.hub.tools.prefs.mac.profiles.confirm_remove = Some(pid.clone());
                        cx.notify();
                    },
                )
                .text_color(rgb(RED))
                .disabled(busy)
                .debug_selector(move || format!("profile-remove-{id_sel}")),
            );
        }

        let mut item = stack().child(main_row);
        if confirming {
            let target = profile.clone();
            let id_sel = profile.id.clone();
            item = item.child(
                div().px_5().pb_4().child(
                    stack()
                        .p_4()
                        .rounded_lg()
                        .gap_2()
                        .bg(rgb(hig::NEGATIVE))
                        .child(label(format!("Remove server profile “{}”?", profile.name)))
                        .child(meta(
                            "Conversations and Knowledge on the remote server remain intact.",
                        ))
                        .child(
                            row()
                                .flex_wrap()
                                .justify_end()
                                .gap_2()
                                .child(
                                    link("cancel-remove-profile", "Cancel", cx, |s, _, cx| {
                                        s.hub.tools.prefs.mac.profiles.confirm_remove = None;
                                        cx.notify();
                                    })
                                    .debug_selector(|| "profile-remove-cancel".into()),
                                )
                                .child(
                                    link(
                                        "confirm-remove-profile",
                                        "Remove",
                                        cx,
                                        move |s, _, cx| {
                                            s.confirm_remove_profile(target.clone(), cx);
                                        },
                                    )
                                    .danger()
                                    .debug_selector(
                                        move || format!("profile-remove-confirm-{id_sel}"),
                                    ),
                                ),
                        ),
                ),
            );
        }
        item
    }

    fn add_remote_server_card(&self, cx: &Cx) -> Div {
        let state = &self.hub.tools.prefs.mac.profiles;
        let auth_tab = state.auth_tab;
        let name_val = state.name.read(cx).value().to_string();
        let url_val = state.url.read(cx).value().to_string();
        let device_val = state.device_name.read(cx).value().to_string();
        let login_val = state.owner_login.read(cx).value().to_string();
        let password_val = state.owner_password.read(cx).value().to_string();
        let pairing_val = state.pairing_input.read(cx).value().to_string();
        let ts_val = state.tailscale_hosts.read(cx).value().to_string();

        let normalized_url = profiles::normalize_server_url(&url_val);
        let pairing_is_uri = pairing_val.trim().starts_with("vesper-pair://");

        let can_owner_login =
            !normalized_url.is_empty() && !login_val.trim().is_empty() && !password_val.is_empty();
        let can_pairing_code =
            pairing_is_uri || (!normalized_url.is_empty() && !pairing_val.trim().is_empty());

        let candidates = profiles::preview_candidates(profiles::PreviewParams {
            auth_tab,
            profile_name: &name_val,
            server_url: &url_val,
            device_name: &device_val,
            pairing_input: &pairing_val,
            tailscale_hosts_raw: &ts_val,
            contribute_local_runner: state.contribute_runner,
            runner_ac_only: state.runner_ac_only,
        });

        let mut auth_bar = row()
            .flex_wrap()
            .gap_1()
            .p_1()
            .rounded_lg()
            .bg(rgb(hig::SUNKEN));
        for (i, title) in ["Owner login", "Browser pairing", "Pairing URI / code"]
            .into_iter()
            .enumerate()
        {
            auth_bar = auth_bar.child(
                tab(("profile-auth-tab", i), title, auth_tab == i)
                    .debug_selector(move || format!("profile-auth-tab-{i}"))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let st = &mut s.hub.tools.prefs.mac.profiles;
                        st.auth_tab = i;
                        st.cancel_auth();
                        st.error = None;
                        cx.notify();
                    })),
            );
        }

        let field_block = |title: &'static str, input: &Entity<InputState>| {
            stack()
                .gap_1()
                .child(meta(title))
                .child(Input::new(input).aria_label(title))
        };

        let mut form = stack()
            .px_5()
            .py_4()
            .gap_4()
            .child(
                row()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        stack()
                            .flex_1()
                            .min_w(rems(10.))
                            .gap_1()
                            .child(
                                label("Add Remote Vesper Server")
                                    .text_size(rems(1.))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(meta(
                                "Connect over HTTPS or Tailscale using an owner device token (vcd_) or a one-time pairing code.",
                            )),
                    )
                    .child(
                        pref_button(link("cancel-add-profile-top", "Cancel", cx, |s, w, cx| {
                            let st = &mut s.hub.tools.prefs.mac.profiles;
                            st.adding = false;
                            st.clear_add_inputs(w, cx);
                            st.error = None;
                            cx.notify();
                        }))
                        .debug_selector(|| "profile-add-cancel".into()),
                    ),
            )
            .child(auth_bar)
            .child(field_block("Profile name", &state.name))
            .when(auth_tab != 2 || !pairing_is_uri, |f| {
                f.child(field_block("Server URL", &state.url))
            })
            .child(field_block("Device name", &state.device_name));

        match auth_tab {
            0 => {
                form = form
                    .child(field_block("Owner username / login", &state.owner_login))
                    .child(field_block("Owner password", &state.owner_password));
            }
            1 => {
                if let (Some(code), Some(verify_url)) =
                    (state.pairing_code.clone(), state.verify_url.clone())
                {
                    let copy_url = verify_url.clone();
                    form = form.child(
                        stack()
                            .p_4()
                            .rounded_lg()
                            .gap_3()
                            .bg(rgb(hig::SELECTED))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap_3()
                                    .child(meta("Verification code:"))
                                    .child(label(code).font_weight(FontWeight::BOLD))
                                    .child(div().flex_1())
                                    .child(meta("Waiting for approval…")),
                            )
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        link(
                                            "open-approval",
                                            "Open approval page",
                                            cx,
                                            move |_, _, cx| {
                                                cx.open_url(&verify_url);
                                            },
                                        )
                                        .primary(),
                                    )
                                    .child(pref_button(link(
                                        "copy-approval",
                                        "Copy link",
                                        cx,
                                        move |s, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_url.clone(),
                                            ));
                                            s.hub.tools.prefs.mac.profiles.status =
                                                Some("Approval link copied.".into());
                                            cx.notify();
                                        },
                                    )))
                                    .child(pref_button(link(
                                        "restart-pairing",
                                        "Restart",
                                        cx,
                                        |s, _, cx| {
                                            s.hub.tools.prefs.mac.profiles.cancel_auth();
                                            cx.notify();
                                        },
                                    ))),
                            ),
                    );
                } else {
                    form = form.child(
                        row()
                            .flex_wrap()
                            .gap_3()
                            .child(
                                meta("Approve this device in your browser to mint a revocable vcd_ owner token.")
                                    .flex_1()
                                    .min_w(rems(10.)),
                            )
                            .child(
                                link(
                                    "start-browser-pairing",
                                    if state.busy_add {
                                        "Starting…"
                                    } else {
                                        "Start browser pairing"
                                    },
                                    cx,
                                    |s, w, cx| s.submit_browser_pairing(w, cx),
                                )
                                .primary()
                                .disabled(state.busy_add || normalized_url.is_empty())
                                .debug_selector(|| "profile-start-browser-pairing".into()),
                            ),
                    );
                }
            }
            _ => {
                form = form
                    .child(field_block(
                        "Pairing URI or one-time code",
                        &state.pairing_input,
                    ))
                    .child(meta(
                        "Paste a full companion pairing URI (includes TLS certificate pin and Tailscale hosts) or enter a Server URL above with a one-time vcp_ code.",
                    ));
            }
        }

        form = form.child(field_block(
            "Tailscale fallback hosts",
            &state.tailscale_hosts,
        ));

        if self.show_runner_contribution() {
            form = form
                .child(
                    row()
                        .flex_wrap()
                        .gap_3()
                        .child(setting(
                            "Contribute this Mac’s local runner",
                            "Runs local microVM turns for this remote server when connected.",
                        ))
                        .child(
                            pref_switch(
                                "add-profile-contribute",
                                "Contribute this Mac’s local runner",
                                state.contribute_runner,
                            )
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.hub.tools.prefs.mac.profiles.contribute_runner ^= true;
                                cx.notify();
                            })),
                        ),
                )
                .when(state.contribute_runner, |f| {
                    f.child(
                        row()
                            .flex_wrap()
                            .gap_3()
                            .child(setting(
                                "Pause contributed runner when on battery power",
                                "",
                            ))
                            .child(
                                pref_switch(
                                    "add-profile-ac-only",
                                    "Pause contributed runner when on battery power",
                                    state.runner_ac_only,
                                )
                                .on_click(cx.listener(
                                    |s, _, _, cx| {
                                        s.hub.tools.prefs.mac.profiles.runner_ac_only ^= true;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                });
        }

        if !candidates.is_empty() {
            let mut order = stack()
                .p_3()
                .rounded_lg()
                .gap_2()
                .bg(rgb(hig::SUNKEN))
                .child(meta("Failover resolution order"));
            for (idx, candidate) in candidates.iter().enumerate() {
                order = order.child(
                    row()
                        .flex_wrap()
                        .gap_2()
                        .child(meta(format!("{}.", idx + 1)))
                        .child(meta(candidate.url.clone()).flex_1().min_w_0())
                        .child(badge(profiles::transport_label(candidate.transport), MUTED)),
                );
            }
            form = form.child(order);
        }

        let mut footer = row()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(pref_button(link(
                "cancel-add-profile",
                "Cancel",
                cx,
                |s, w, cx| {
                    let st = &mut s.hub.tools.prefs.mac.profiles;
                    st.adding = false;
                    st.clear_add_inputs(w, cx);
                    st.error = None;
                    cx.notify();
                },
            )));
        if auth_tab == 0 {
            footer = footer.child(
                link(
                    "submit-owner-login",
                    if state.busy_add {
                        "Signing in…"
                    } else {
                        "Sign in & connect"
                    },
                    cx,
                    |s, w, cx| s.submit_owner_login(w, cx),
                )
                .primary()
                .disabled(state.busy_add || !can_owner_login)
                .debug_selector(|| "profile-submit-owner-login".into()),
            );
        } else if auth_tab == 2 {
            footer = footer.child(
                link(
                    "submit-pairing-code",
                    if state.busy_add {
                        "Pairing…"
                    } else {
                        "Redeem & connect"
                    },
                    cx,
                    |s, w, cx| s.submit_pairing_code(w, cx),
                )
                .primary()
                .disabled(state.busy_add || !can_pairing_code)
                .debug_selector(|| "profile-submit-pairing".into()),
            );
        }

        pref_group().child(form.child(rule()).child(footer))
    }
}

/// The status lines under the contributed runner toggle: one per runner (its
/// role named) when the host reports them, else the overall state.
fn contributed_runner_status_lines(status: &Value, server: &str) -> Vec<(String, u32)> {
    let line = |state: &Value, label: &str| -> Option<(String, u32)> {
        let named = |text: &str| format!("{label} runner: {text}");
        match state["state"].as_str() {
            Some("paused_on_battery") => Some((
                named("paused on battery power. Resumes automatically when connected to AC."),
                MUTED,
            )),
            Some("enrolling") => Some((named(&format!("enrolling with {server}…")), MUTED)),
            Some("starting") => Some((
                named(&format!(
                    "started (PID {}), waiting for {server} to confirm the connection…",
                    state["pid"].as_i64().unwrap_or_default()
                )),
                MUTED,
            )),
            Some("running") => Some((
                named(&format!(
                    "connected (PID {}).",
                    state["pid"].as_i64().unwrap_or_default()
                )),
                GREEN,
            )),
            Some("error") => state["error"].as_str().map(|err| (named(err), RED)),
            _ => None,
        }
    };
    match status["runners"].as_array() {
        Some(runners) if !runners.is_empty() => runners
            .iter()
            .filter_map(|r| line(r, r["label"].as_str().unwrap_or("Local")))
            .collect(),
        _ => line(status, "Local").into_iter().collect(),
    }
}

#[cfg(test)]
mod runner_status_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_lines_name_each_runner_and_show_its_error() {
        let status = json!({
            "profileId": "remote",
            "state": "error",
            "error": "microVM runner: kernel not found",
            "runners": [
                {"role": "microvm", "label": "microVM", "state": "error", "error": "kernel not found"},
                {"role": "host", "label": "Host", "state": "running", "pid": 42},
            ],
        });
        assert_eq!(
            contributed_runner_status_lines(&status, "gke"),
            vec![
                ("microVM runner: kernel not found".to_owned(), RED),
                ("Host runner: connected (PID 42).".to_owned(), GREEN),
            ]
        );
    }

    #[test]
    fn a_launched_runner_reads_as_connected_only_once_the_server_confirms() {
        let status = json!({
            "state": "starting",
            "pid": 7,
            "runners": [
                {"role": "microvm", "label": "microVM", "state": "starting", "pid": 7},
                {"role": "host", "label": "Host", "state": "running", "pid": 8},
            ],
        });
        assert_eq!(
            contributed_runner_status_lines(&status, "gke"),
            vec![
                (
                    "microVM runner: started (PID 7), waiting for gke to confirm the connection…"
                        .to_owned(),
                    MUTED
                ),
                ("Host runner: connected (PID 8).".to_owned(), GREEN),
            ]
        );
    }

    #[test]
    fn status_lines_fall_back_to_the_overall_state() {
        let status = json!({"profileId": "remote", "state": "enrolling"});
        assert_eq!(
            contributed_runner_status_lines(&status, "gke"),
            vec![("Local runner: enrolling with gke…".to_owned(), MUTED)]
        );
        assert!(contributed_runner_status_lines(&json!({"state": "stopped"}), "gke").is_empty());
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use vesper_client_store::profiles::{
        cr_profile_embedded_default, cr_profile_remote_authenticated,
    };

    fn click(ui: &mut VisualTestContext, name: &'static str) {
        let bounds = ui
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("Missing debug selector {name}"));
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    }

    #[gpui::test]
    fn server_profiles_inline_crud_runner_toggle_and_add_form(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let store = CrProfileStore::open_in_memory().unwrap();
        let embedded = cr_profile_embedded_default("http://127.0.0.1:8080".into());
        let remote = cr_profile_remote_authenticated(
            "remote-studio".into(),
            "Studio Server".into(),
            "https://studio.tailnet.ts.net".into(),
            "dev-1".into(),
            "Studio Mac".into(),
            vec!["100.64.0.10".into()],
            false,
            true,
        );
        store.upsert(embedded.clone(), false).unwrap();
        store.upsert(remote.clone(), true).unwrap();

        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(960.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                let mut prefs: Value = serde_json::from_str(
                    &vesper_client_shell::settings::native_settings::sh_set_native_settings_defaults_json(),
                )
                .unwrap();
                prefs["status"] = json!({
                    "contributedRunner": {
                        "profileId": "remote-studio",
                        "state": "running",
                        "pid": 4242,
                        "runners": [
                            {"role": "microvm", "label": "microVM", "state": "running", "pid": 4242},
                            {"role": "host", "label": "Host", "state": "error", "error": "exited with status 1"}
                        ]
                    }
                });
                s.apply_preferences(prefs, w, cx);
                s.hub.tools.prefs.mac.profiles.inject_store(store.clone());
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);

        // Open /settings/server -> jumps directly to General -> Server profiles tab.
        ui.update(|w, cx| ws.update(cx, |s, cx| s.hub_open("/settings/server", w, cx)));
        ui.run_until_parked();
        ui.read(|cx| {
            let s = ws.read(cx);
            assert_eq!(s.hub.tools.prefs.page, "general");
            assert_eq!(s.pref_tab(), 1);
        });

        // Toggle contributed Mac runner on active remote profile.
        click(&mut ui, "profile-contribute-runner");
        assert!(
            store
                .get("remote-studio".into())
                .unwrap()
                .contribute_local_runner
        );
        assert!(ui.debug_bounds("profile-runner-ac-only").is_some());

        // Toggle AC-only off.
        click(&mut ui, "profile-runner-ac-only");
        assert!(!store.get("remote-studio".into()).unwrap().runner_ac_only);

        // Open inline Add Remote Server form and exercise all 3 auth tabs + failover preview.
        click(&mut ui, "profile-add-open");
        assert!(ui.debug_bounds("profile-submit-owner-login").is_some());
        click(&mut ui, "profile-auth-tab-1");
        assert!(ui.debug_bounds("profile-start-browser-pairing").is_some());
        click(&mut ui, "profile-auth-tab-2");
        assert!(ui.debug_bounds("profile-submit-pairing").is_some());
        click(&mut ui, "profile-add-cancel");
        assert!(ui.debug_bounds("profile-add-open").is_some());

        // Switch active profile to Embedded Local Mac.
        click(&mut ui, "profile-switch-embedded");
        assert_eq!(store.active_profile_id().as_deref(), Some("embedded-local"));
        assert!(ui.debug_bounds("profile-restart-later").is_some());
        click(&mut ui, "profile-restart-later");

        // Remove remote profile via inline confirmation.
        click(&mut ui, "profile-remove-remote-studio");
        click(&mut ui, "profile-remove-confirm-remote-studio");
        assert!(store.get("remote-studio".into()).is_none());
    }

    #[gpui::test]
    fn server_profiles_also_render_inline_without_mac_preferences_for_linux(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let store = CrProfileStore::open_in_memory().unwrap();
        let remote = cr_profile_remote_authenticated(
            "remote-linux".into(),
            "Linux Box".into(),
            "https://linux.tailnet.ts.net".into(),
            "dev-lnx".into(),
            "ThinkPad".into(),
            vec![],
            false,
            true,
        );
        store.upsert(remote, true).unwrap();

        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(960.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut s = Workspace::new(w, cx);
                // Keep desktop.preferences = Value::Null (Linux / non-managed mode).
                s.hub.tools.prefs.mac.profiles.inject_store(store.clone());
                s
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);

        ui.update(|w, cx| ws.update(cx, |s, cx| s.settings_page("general", w, cx)));
        ui.run_until_parked();
        assert!(ui.debug_bounds("profile-add-open").is_some());
        assert!(ui.debug_bounds("profile-remove-remote-linux").is_some());
        click(&mut ui, "profile-add-open");
        assert!(ui.debug_bounds("profile-submit-owner-login").is_some());
    }
}
