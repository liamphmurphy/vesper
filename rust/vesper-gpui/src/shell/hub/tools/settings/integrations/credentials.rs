//! A provider login lives only in its sheet. Never put keys, callbacks or device
//! codes into the Settings cache, general-purpose form drafts or the chat.
use super::*;
use vesper_client_shell::settings::settings_helpers::{
    ShSetSignInViewState as Step, sh_set_provider_sign_in_step, sh_set_provider_sign_in_view,
};

#[derive(Clone, Copy)]
pub(super) struct Provider {
    pub name: &'static str,
    pub secret: &'static str,
    pub harness: Option<&'static str>,
    login: &'static str,
    key: Option<&'static str>,
}

pub(super) const PROVIDERS: [Provider; 4] = [
    Provider {
        name: "Codex",
        secret: "harness:openai",
        harness: Some("codex"),
        login: "codex",
        key: Some("OpenAI API key"),
    },
    Provider {
        name: "Claude Code",
        secret: "harness:anthropic",
        harness: Some("claude-code"),
        login: "claude",
        key: Some("Anthropic API key"),
    },
    Provider {
        name: "Antigravity",
        secret: "harness:google",
        harness: Some("antigravity"),
        login: "antigravity",
        key: None,
    },
    GITHUB,
];

const GITHUB: Provider = Provider {
    name: "GitHub",
    secret: "git:pat",
    harness: None,
    login: "github",
    key: None,
};

fn login_url(provider: &str, link: &str) -> bool {
    // Match the runner's provider restrictions before handing a URL to the OS.
    let Ok(url) = url::Url::parse(link) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && match (provider, url.host_str()) {
            ("claude", Some("claude.com" | "claude.ai")) | ("codex", Some("auth.openai.com")) => {
                true
            }
            ("github", Some("github.com")) => url.path().trim_end_matches('/') == "/login/device",
            ("antigravity", Some("accounts.google.com")) => url.path().starts_with("/o/oauth2/"),
            _ => false,
        }
}

struct Session {
    provider: Provider,
    id: String,
    workflow: bool,
}

impl Session {
    fn path(&self) -> String {
        format!("/api/v1/sign-ins/{}", self.id)
    }

    fn step(&self, data: &Value) -> Step {
        if !valid(&self.id)
            || data["id"] != self.id
            || data["provider"] != self.provider.login
            || !matches!(
                field(data, "status"),
                "pending" | "running" | "verifying" | "done" | "failed" | "cancelled"
            )
        {
            return Step::Failed {
                message: "Unexpected sign-in response. Start again.".into(),
            };
        }
        let view = sh_set_provider_sign_in_view(
            string(data, "status"),
            string(data, "error"),
            string(data, "url"),
            string(data, "user_code"),
            data["needs_code"] == true,
        );
        if let Step::Open { url, .. } = &view
            && !login_url(self.provider.login, url)
        {
            return Step::Failed {
                message: "The sign-in link didn’t match this provider.".into(),
            };
        }
        view
    }

    fn show(self: Rc<Self>, data: Value, s: &mut Workspace, w: &mut Window, cx: &mut Cx) {
        let h = self.provider;
        let step = self.step(&data);
        let title = format!("Sign in to {}", h.name);
        let sheet = match &step {
            Step::Done => {
                s.credential_saved("Saved", w, cx);
                if self.workflow {
                    s.show_sheet(Sheet::new("GitHub reconnected",
                        "The workspace credential has been replaced. Return to the failed push and choose Ask to retry. No push was sent."), w, cx);
                }
                return;
            }
            Step::Failed { message } => {
                let sheet = Sheet::new(format!("{} sign-in failed", h.name), message.clone())
                    .action(
                        if self.workflow {
                            "Try again…"
                        } else {
                            "Back to credentials"
                        },
                        move |s, _, w, cx| {
                            if self.workflow {
                                s.reconnect_github(w, cx);
                            } else {
                                s.manage_provider(h, w, cx);
                            }
                            Ok(())
                        },
                    );
                s.show_sheet(sheet, w, cx);
                return;
            }
            Step::Starting => Sheet::new(title, "Waiting for the runner to start sign-in…"),
            Step::Verifying => Sheet::new(title, "Verifying your sign-in…"),
            Step::Open {
                url,
                code,
                paste_back,
            } => {
                let mut detail = sh_set_provider_sign_in_step(h.login.into()).unwrap_or_default();
                if !code.is_empty() {
                    detail.push_str(&format!("\n\nDevice code   {code}"));
                }
                let url = url.clone();
                let mut sheet =
                    Sheet::new(title, detail).action("Open sign-in page", move |_, _, _, cx| {
                        cx.open_url(&url);
                        Ok(())
                    });
                if !code.is_empty() {
                    let code = code.clone();
                    sheet = sheet.action("Copy code", move |_, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                        Ok(())
                    });
                }
                if *paste_back {
                    let login = self.clone();
                    let label = if h.login == "antigravity" {
                        "Authorization code or callback URL"
                    } else {
                        "Authorization code"
                    };
                    sheet = sheet.secret(label, w, cx).action(
                        "Submit code",
                        move |s, values, w, cx| {
                            let code = values[0].trim();
                            if code.is_empty()
                                || code.len() > 2000
                                || code.chars().any(char::is_control)
                            {
                                return Err(
                                    "Paste the single-line code from the sign-in page.".into()
                                );
                            }
                            let login = login.clone();
                            s.sheet_request(
                                Method::POST,
                                format!("{}/code", login.path()),
                                Some(json!({"code":code})),
                                w,
                                cx,
                                move |s, v, w, cx| login.show(v, s, w, cx),
                            );
                            Ok(())
                        },
                    );
                }
                sheet
            }
        };
        let path = self.path();
        let sheet = sheet.on_cancel("Cancel sign-in", move |s, w, cx| {
            s.request(Method::DELETE, path, None, w, cx, |s, result, w, cx| {
                if result.is_err() {
                    s.hub.notice = Some(
                        "Couldn’t confirm cancellation. Check credentials before trying again."
                            .into(),
                    );
                }
                s.fetch_hub("Credentials", "secrets".into(), w, cx);
            });
        });
        let token = sheet.token.clone();
        s.show_sheet(sheet, w, cx);
        self.poll(token, step, 0, w, cx);
    }

    // Reuse the input while the runner is waiting. A late poll must never
    // overwrite a code submission, a different sheet or another account.
    fn poll(
        self: Rc<Self>,
        token: Rc<()>,
        previous: Step,
        failures: u8,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        cx.spawn_in(w, async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1 << failures))
                .await;
            let _ = weak.update_in(cx, |s, w, cx| {
                if !s
                    .hub
                    .tools
                    .sheet
                    .as_ref()
                    .is_some_and(|sh| Rc::ptr_eq(&sh.token, &token))
                {
                    return;
                }
                s.request(
                    Method::GET,
                    self.path(),
                    None,
                    w,
                    cx,
                    move |s, result, w, cx| {
                        let Some(sheet) = s
                            .hub
                            .tools
                            .sheet
                            .as_ref()
                            .filter(|sh| Rc::ptr_eq(&sh.token, &token))
                        else {
                            return;
                        };
                        if sheet.busy {
                            self.poll(token, previous, 0, w, cx);
                            return;
                        }
                        match result {
                            Ok(data) if self.step(&data) != previous => self.show(data, s, w, cx),
                            Ok(_) => self.poll(token, previous, 0, w, cx),
                            Err(_) if failures < 3 => {
                                self.poll(token, previous, failures + 1, w, cx)
                            }
                            Err(e) => {
                                s.sheet_error(format!("{e} Cancel this sign-in and try again."), cx)
                            }
                        }
                    },
                );
            });
        })
        .detach();
    }
}

impl Workspace {
    pub(in crate::shell) fn reconnect_github(&mut self, w: &mut Window, cx: &mut Cx) {
        let sheet = Sheet::new(
            "Allow GitHub workflow changes?",
            "Vesper will ask GitHub for the workflow permission to create and edit GitHub Actions workflows in repositories this account can write to. Signing in replaces the GitHub credential for this workspace until replaced or revoked. This does not approve or retry a push.",
        ).action("Continue to GitHub", |s, _, w, cx| {
            s.start_login(GITHUB, true, w, cx);
            Ok(())
        });
        self.show_sheet(sheet, w, cx);
    }

    fn start_login(&mut self, h: Provider, workflow: bool, w: &mut Window, cx: &mut Cx) {
        let mut body = json!({"provider": h.login});
        if workflow {
            body["github_workflow"] = json!(true);
        }
        self.sheet_request(
            Method::POST,
            "/api/v1/sign-ins".into(),
            Some(body),
            w,
            cx,
            move |s, v, w, cx| {
                Rc::new(Session {
                    provider: h,
                    id: string(&v, "id"),
                    workflow,
                })
                .show(v, s, w, cx);
            },
        );
    }

    pub(super) fn manage_provider(&mut self, h: Provider, w: &mut Window, cx: &mut Cx) {
        let data = self.hub.data("Credentials");
        let title = format!("{} credentials", h.name);
        let host_login = h.harness.is_some() && data["harness_keys_required"] == false;
        if !host_login && data["key_configured"] != true {
            self.show_sheet(
                Sheet::new(
                    title,
                    "The server needs an encryption key before it can store credentials.",
                ),
                w,
                cx,
            );
            return;
        }
        let can_sign_in = data["sign_in_available"] == true && !host_login;
        let mut detail = if host_login {
            "This server uses the CLI login on its host. Sign in there, then check the connection here.".to_string()
        } else if h.login == "github" {
            if can_sign_in {
                "Sign in to GitHub or paste a personal access token for repository access.".into()
            } else {
                "Paste a personal access token or connect a runner to sign in to GitHub.".into()
            }
        } else if !can_sign_in {
            "Subscription sign-in needs a connected runner that supports sign-in. Start the runner and refresh to try again.".to_string()
        } else if let Some(key_name) = h.key {
            format!("Use your subscription or a separately billed {key_name}.")
        } else {
            "Antigravity uses your Google account. Sign in and paste the authorization code or callback URL here.".to_string()
        };
        if !host_login && array(data, "secrets").iter().any(|v| v["name"] == h.secret) {
            detail.push_str(
                " A successful connection replaces the current credential for this workspace.",
            );
        }
        let mut sheet = Sheet::new(title, detail);
        if can_sign_in {
            let action = match h.login {
                "antigravity" => "Sign in with Google",
                "github" => "Sign in with GitHub",
                _ => "Sign in with subscription",
            };
            sheet = sheet.action(action, move |s, _, w, cx| {
                s.start_login(h, false, w, cx);
                Ok(())
            });
            if h.login == "github" {
                sheet = sheet.action("Workflow access…", |s, _, w, cx| {
                    s.reconnect_github(w, cx);
                    Ok(())
                });
            }
        }
        if h.harness.is_none() {
            let scope = array(data, "secrets")
                .iter()
                .find(|s| s["name"] == h.secret)
                .map(|s| string(s, "grants_scope"))
                .unwrap_or_default();
            sheet = sheet.action("Use token…", move |s, _, w, cx| {
                s.replace_credential(h.secret.into(), scope.clone(), w, cx);
                Ok(())
            });
        } else if host_login {
            sheet = sheet.action("Check connection", move |s, _, w, cx| {
                s.verify_connection(h, None, w, cx);
                Ok(())
            });
        } else if let Some(key_name) = h.key {
            sheet = sheet.action("Use API key…", move |s, _, w, cx| {
                let detail = "Vesper checks the key before replacing your workspace credential. \
                              The saved key is encrypted.";
                let sheet = Sheet::new(key_name, detail)
                    .secret("API key", w, cx)
                    .action("Verify and save", move |s, values, w, cx| {
                        let key = values[0].trim();
                        if key.is_empty()
                            || key.len() > 16 * 1024
                            || key.chars().any(char::is_whitespace)
                        {
                            return Err("Enter a single API key without spaces.".into());
                        }
                        s.verify_connection(h, Some(key), w, cx);
                        Ok(())
                    });
                s.show_sheet(sheet, w, cx);
                Ok(())
            });
        }
        if !can_sign_in && !host_login {
            sheet = sheet.action("Refresh", move |s, _, w, cx| {
                s.sheet_request(
                    Method::GET,
                    "/api/v1/secrets".into(),
                    None,
                    w,
                    cx,
                    move |s, v, w, cx| {
                        s.hub.data.insert("Credentials", v);
                        s.manage_provider(h, w, cx);
                    },
                );
                Ok(())
            });
        }
        self.show_sheet(sheet, w, cx);
    }

    fn verify_connection(&mut self, h: Provider, key: Option<&str>, w: &mut Window, cx: &mut Cx) {
        let Some(harness) = h.harness else { return };
        let message = if key.is_some() {
            "Saved"
        } else {
            "Connection test completed"
        };
        self.sheet_request(
            Method::POST,
            format!("/api/v1/harness/{harness}/verify"),
            key.map(|key| json!({"kind":"api_key","credential":key})),
            w,
            cx,
            move |s, v, w, cx| {
                if v["ok"] == true {
                    s.credential_saved(message, w, cx);
                } else {
                    s.sheet_error(
                        v["error"]
                            .as_str()
                            .unwrap_or("Couldn’t verify this connection. Try again shortly."),
                        cx,
                    );
                }
            },
        );
    }

    pub(super) fn replace_credential(
        &mut self,
        name: String,
        scope: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let detail =
            "This replaces the workspace credential. Vesper never displays the saved value.";
        let sheet = Sheet::new(format!("Update {name}"), detail)
            .secret("New value", w, cx)
            .action("Save credential", move |s, fields, w, cx| {
                let value = &fields[0];
                if value.trim().is_empty() {
                    return Err("Enter a new value.".into());
                }
                let body = json!({"name": name, "value": value, "grants_scope": scope});
                s.sheet_request(
                    Method::PUT,
                    "/api/v1/secrets".into(),
                    Some(body),
                    w,
                    cx,
                    |s, _, w, cx| {
                        s.close_sheet(cx);
                        w.focus(&s.focus, cx);
                        s.hub.notice = Some("Saved".into());
                        s.fetch_hub("Credentials", "secrets".into(), w, cx);
                    },
                );
                Ok(())
            });
        self.show_sheet(sheet, w, cx);
    }

    fn credential_saved(&mut self, message: &str, w: &mut Window, cx: &mut Cx) {
        self.close_sheet(cx);
        w.focus(&self.focus, cx);
        self.hub.notice = Some(message.into());
        self.fetch_hub("Credentials", "secrets".into(), w, cx);
        self.fetch_hub("Models", "chat-models".into(), w, cx);
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests;
