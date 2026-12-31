//! Rich connector proposal cards and post-connect receipts for chat.
use super::*;
use Decision::*;
use Kind::Connector;
use gpui_kit_assets::IconName as Glyph;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Receipt {
    pub id: String,
    pub connector_id: String,
    pub name: String,
    pub tool_count: usize,
    pub allow_count: usize,
    pub ask_count: usize,
    pub space_label: String,
    pub suggested_task: Option<(String, String)>,
}

fn safe_https_url(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    (parsed.scheme() == "https" && parsed.host().is_some()).then(|| parsed.to_string())
}

pub(super) fn connector_visual(id_or_cat: &str) -> (Glyph, u32) {
    match id_or_cat.to_ascii_lowercase().as_str() {
        "github" => (Glyph::GitPullRequest, TEXT),
        "notion" | "docs" => (Glyph::BookOpen, TEXT),
        "linear" => (Glyph::Target, style::BLUE),
        "atlassian" | "planning" => (Glyph::Layers, style::BLUE),
        "sentry" | "observability" => (Glyph::Activity, style::RED),
        "stripe" | "payments" => (Glyph::DollarSign, style::VIOLET),
        "supabase" => (Glyph::Database, style::GREEN),
        "cloudflare" => (Glyph::CloudUpload, style::ORANGE),
        "google-drive" => (Glyph::FolderOpen, style::GREEN),
        "dev" => (Glyph::CodeXml, style::BLUE),
        _ => (Glyph::Plug, style::BLUE),
    }
}

pub(super) fn is_official_remote(v: &Value) -> bool {
    v["kind"] != "desktop_stdio"
        && v["kind"] != "server_stdio"
        && v["template"].is_object()
        && !field(&v["template"], "id").is_empty()
}

pub(super) fn receipt_from_response(
    proposal: &Value,
    response: &Value,
    space_label: String,
) -> Option<Receipt> {
    let conn = &response["connector"];
    let connector_id = field(conn, "id").to_owned();
    if connector_id.is_empty() {
        return None;
    }
    let tools = array(conn, "tools");
    let allow_count = tools.iter().filter(|t| t["policy"] == "allow").count();
    let ask_count = tools.iter().filter(|t| t["policy"] == "ask").count();
    let task = proposal["template"]["suggested_task"]
        .as_object()
        .and_then(|w| {
            let title = w.get("title")?.as_str()?.trim().to_owned();
            let prompt = w.get("prompt")?.as_str()?.trim().to_owned();
            (!title.is_empty() && !prompt.is_empty()).then_some((title, prompt))
        });
    let name = {
        let n = field(conn, "name");
        if n.is_empty() {
            field(proposal, "name")
        } else {
            n
        }
        .to_owned()
    };
    Some(Receipt {
        id: field(proposal, "id").to_owned(),
        connector_id,
        name,
        tool_count: tools.len(),
        allow_count,
        ask_count,
        space_label,
        suggested_task: task,
    })
}

fn kv_row(key: &'static str, value: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap_3()
        .text_sm()
        .child(
            div()
                .w(px(116.))
                .flex_none()
                .text_color(rgb(MUTED))
                .child(key),
        )
        .child(div().flex_1().min_w_0().child(value))
}

fn auth_description(v: &Value) -> &'static str {
    let tpl = &v["template"];
    match field(tpl, "auth_mode") {
        "dcr" => "OAuth 2.1 with dynamic client registration (no key needed)",
        "token" if field(tpl, "id") == "github" => {
            "Fine-grained personal access token (encrypted server-side)"
        }
        "token" => "API Bearer token (encrypted server-side)",
        "custom_oauth" => "OAuth 2.1 with pre-registered client ID and callback URL",
        _ => match field(v, "auth_kind") {
            "oauth" => "OAuth 2.1 sign-in (PKCE S256)",
            "token" => "Bearer token (encrypted server-side, never in chat)",
            _ => "No authentication required",
        },
    }
}

fn space_scope_label(spaces: &[vesper_app_core::SpaceSummary], ids: &[String]) -> String {
    if ids.is_empty() {
        return "All Spaces".into();
    }
    let names: Vec<String> = ids
        .iter()
        .map(|id| {
            spaces
                .iter()
                .find(|s| s.id == *id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Restricted Space".into())
        })
        .collect();
    if names.len() == 1 {
        names[0].clone()
    } else {
        names.join(", ")
    }
}

impl Workspace {
    pub(super) fn connector_proposal_card(
        &self,
        i: usize,
        v: &Value,
        anchor: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let d = &self.pages[i];
        let p = &d.proposals;
        let id = field(v, "id").to_owned();
        let key = format!("{i}-connector-{id}");
        let t = Ticket {
            kind: Connector,
            rows: vec![v.clone()],
        };
        let locked = p.busy || d.archived || p.failures.contains(&Connector);
        let expanded = p.expanded.contains(&(Connector, id.clone()));
        let managed = t.managed();
        let official = is_official_remote(v);
        let tpl = &v["template"];
        let needs_review = !expanded && !official;
        let token_needed = t.needs_secret();
        let status_color = if token_needed {
            style::ORANGE
        } else {
            style::BLUE
        };
        let status_label = if token_needed {
            "Setup needed"
        } else {
            "Needs you"
        };
        let (glyph, tint) = if managed {
            (gpui_kit_assets::IconName::HardDrive, MUTED)
        } else if official {
            connector_visual(field(tpl, "id"))
        } else {
            (Glyph::Plug, style::BLUE)
        };

        let alt_ro = field(tpl, "alt_readonly_url");
        let use_ro = !alt_ro.is_empty() && p.connector_readonly.contains(&id);
        let effective_url = if use_ro { alt_ro } else { field(v, "url") };

        let selected_spaces = p.connector_spaces.get(&id).cloned().unwrap_or_else(|| {
            array(v, "space_ids")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
        let scope_label = space_scope_label(&self.spaces, &selected_spaces);

        let subtitle = if managed {
            format!(
                "Managed plugin  ·  {}  ·  {}",
                match field(v, "kind") {
                    "desktop_stdio" => "Desktop host",
                    _ => "Server process",
                },
                field(v, "source_type")
            )
        } else if official {
            format!(
                "Official template  ·  Server-side  ·  {}",
                match field(v, "auth_kind") {
                    "oauth" => "OAuth 2.1 (PKCE)",
                    "token" => "Encrypted token",
                    _ => "No auth",
                }
            )
        } else {
            format!(
                "Custom remote MCP  ·  Server-side  ·  {}",
                match field(v, "auth_kind") {
                    "oauth" => "OAuth 2.1",
                    "token" => "Bearer token",
                    _ => "No auth",
                }
            )
        };

        let head = style::review_header(
            div().flex().items_center().gap_3().flex_wrap(),
            status_color,
        )
        .child(style::tile(glyph, tint, 38.))
        .child(
            div()
                .flex_1()
                .min_w(px(120.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(field(v, "name").to_owned()),
                )
                .child(
                    div()
                        .mt(px(2.))
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(subtitle),
                ),
        )
        .child(style::review_status(status_label, status_color));

        let mut panel = div()
            .flex()
            .flex_col()
            .gap_3()
            .min_w_0()
            .w_full()
            .border_t_1()
            .border_color(rgb(style::LINE))
            .p(px(15.));

        if locked {
            panel = panel.child(div().text_xs().text_color(rgb(MUTED)).child(if d.archived {
                "Archived chat · review only"
            } else if p.busy {
                "Saving decision…"
            } else {
                "Refresh to verify the latest request before deciding."
            }));
        }

        let reason = field(v, "reason");
        if !reason.is_empty() {
            panel = panel.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .bg(rgb(style::SUNKEN))
                    .border_l_2()
                    .border_color(rgb(style::BLUE))
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .child(format!("“{reason}”")),
            );
        }

        if !managed {
            panel = panel
                .child(kv_row(
                    "Endpoint",
                    div()
                        .font_family("Menlo")
                        .text_size(px(12.))
                        .text_color(rgb(TEXT))
                        .child(effective_url.to_owned()),
                ))
                .child(kv_row("Sign-in", auth_description(v)))
                .child(kv_row(
                    "Default policy",
                    format!("Read-only: Allow  ·  Write tools: Ask  ·  Scope: {scope_label}"),
                ));
        } else {
            let caps = array(v, "requested_capabilities")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            if !caps.is_empty() {
                panel = panel.child(kv_row("Permissions", caps));
            }
            if !field(v, "diff_summary").is_empty() {
                panel = panel.child(kv_row("Change", field(v, "diff_summary").to_owned()));
            }
        }

        if !managed && token_needed {
            let setup_hint = field(tpl, "setup_hint");
            if !setup_hint.is_empty() {
                panel = panel.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(setup_hint.to_owned()),
                );
            }
            let editing = p.input.as_ref().filter(|(ticket, _)| ticket == &t);
            if let Some((_, input)) = editing {
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(Input::new(input)))
                        .child(style::badge("Encrypted", style::GREEN, Glyph::Lock)),
                );
            }
        }

        if !self.spaces.is_empty() && !managed {
            let mut pills = div().flex().flex_wrap().items_center().gap_2().child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child("Spaces:"),
            );
            let all_selected = selected_spaces.is_empty();
            let id_all = id.clone();
            pills = pills.child(
                Button::new(format!("{key}-space-all"))
                    .small()
                    .when(all_selected, |b| b.primary())
                    .when(!all_selected, |b| b.ghost())
                    .disabled(locked)
                    .label("All Spaces")
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.pages[i]
                            .proposals
                            .connector_spaces
                            .insert(id_all.clone(), vec![]);
                        cx.notify();
                    })),
            );
            for sp in &self.spaces {
                let sid = sp.id.clone();
                let sname = sp.name.clone();
                let on = selected_spaces.contains(&sid);
                let id_sp = id.clone();
                let current = selected_spaces.clone();
                pills = pills.child(
                    Button::new(format!("{key}-space-{sid}"))
                        .small()
                        .when(on, |b| b.primary())
                        .when(!on, |b| b.ghost())
                        .disabled(locked)
                        .label(if on { format!("{sname}  ✓") } else { sname })
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            let mut next = current.clone();
                            if next.contains(&sid) {
                                next.retain(|x| x != &sid);
                            } else {
                                next.push(sid.clone());
                            }
                            ws.pages[i]
                                .proposals
                                .connector_spaces
                                .insert(id_sp.clone(), next);
                            cx.notify();
                        })),
                );
            }
            panel = panel.child(pills);
        }

        if let Some(task) = tpl.get("suggested_task").filter(|w| w.is_object()) {
            let wtitle = field(task, "title");
            let wsched = field(task, "schedule");
            let draft_after = p.connector_wisp_after.contains(&id);
            let id_w = id.clone();
            panel = panel.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .bg(rgb(style::SELECTED))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(style::icon(Glyph::Sparkles, style::BLUE, 14.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(120.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("Suggested task: {wtitle}")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(MUTED))
                                    .child(wsched.to_owned()),
                            ),
                    )
                    .child(
                        Button::new(format!("{key}-wisp-after"))
                            .small()
                            .when(draft_after, |b| b.primary())
                            .when(!draft_after, |b| b.ghost())
                            .disabled(locked)
                            .label(if draft_after {
                                "✓ Draft after connect"
                            } else {
                                "Draft after connect"
                            })
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                let set = &mut ws.pages[i].proposals.connector_wisp_after;
                                if !set.remove(&id_w) {
                                    set.insert(id_w.clone());
                                }
                                cx.notify();
                            })),
                    ),
            );
        }

        if expanded {
            let callback_url = field(v, "oauth_callback_url");
            let copied = p.connector_copied.contains(&id);
            let raw_open = p.connector_raw_json.contains(&id);
            let mut details = div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .bg(rgb(style::SUNKEN))
                .border_1()
                .border_color(rgb(BORDER));
            if official {
                details = details.child(kv_row(
                    "Template slug",
                    format!("{}  ·  {}", field(tpl, "id"), field(tpl, "category")),
                ));
            }
            details = details
                .child(kv_row("Endpoint", effective_url.to_owned()))
                .child(kv_row(
                    "OAuth discovery",
                    if field(v, "auth_kind") == "oauth" {
                        "RFC 8414 + Protected Resource Metadata · PKCE S256"
                    } else {
                        "Not used (token or no auth)"
                    },
                ));
            if !callback_url.is_empty() && field(v, "auth_kind") == "oauth" {
                let copy_val = callback_url.to_owned();
                let id_copy = id.clone();
                details = details.child(kv_row(
                    "Callback URL",
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family("Menlo")
                                .text_size(px(12.))
                                .child(callback_url.to_owned()),
                        )
                        .child(
                            Button::new(format!("{key}-copy-cb"))
                                .small()
                                .label(if copied { "Copied" } else { "Copy" })
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copy_val.clone(),
                                    ));
                                    ws.pages[i]
                                        .proposals
                                        .connector_copied
                                        .insert(id_copy.clone());
                                    cx.notify();
                                })),
                        ),
                ));
            }
            details = details
                .child(kv_row(
                    "Space binding",
                    format!("{scope_label} (configurable before approve)"),
                ))
                .child(kv_row(
                    "After approval",
                    "Probe tools → read-only: Allow · writes: Ask",
                ));
            let id_raw = id.clone();
            details = details.child(
                div().pt_1().child(
                    Button::new(format!("{key}-raw-toggle"))
                        .small()
                        .ghost()
                        .label(if raw_open {
                            "▾ Hide raw proposal JSON (debug)"
                        } else {
                            "▸ Show raw proposal JSON (debug)"
                        })
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            let set = &mut ws.pages[i].proposals.connector_raw_json;
                            if !set.remove(&id_raw) {
                                set.insert(id_raw.clone());
                            }
                            ws.pages[i].scroll.invalidate();
                            cx.notify();
                        })),
                ),
            );
            if raw_open {
                let body = serde_json::to_string_pretty(v).unwrap_or_default();
                details = details.child(rich::source_code(format!("{key}-source"), &body, "json"));
            }
            panel = panel.child(details);
        }

        if needs_review {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Review details before approving custom or local connectors."),
            );
        }

        let mut bar = div().flex().flex_wrap().items_center().gap_2();
        let preview_btn = Button::new(format!("{key}-preview"));
        #[cfg(all(test, feature = "snapshots"))]
        let preview_btn = preview_btn.debug_selector(|| "Connector-details".into());
        let id_exp = id.clone();
        bar = bar.child(
            preview_btn
                .small()
                .ghost()
                .label(if expanded {
                    "Details ▴"
                } else {
                    "Details ▾"
                })
                .on_click(cx.listener(move |ws, _, _, cx| {
                    let set = &mut ws.pages[i].proposals.expanded;
                    let k = (Connector, id_exp.clone());
                    if !set.remove(&k) {
                        set.insert(k);
                    }
                    ws.pages[i].scroll.invalidate();
                    cx.notify();
                })),
        );

        if !alt_ro.is_empty() {
            let id_ro = id.clone();
            bar = bar.child(
                Button::new(format!("{key}-ro"))
                    .small()
                    .ghost()
                    .disabled(locked)
                    .label(if use_ro {
                        "✓ Read-only URL"
                    } else {
                        "Read-only URL option"
                    })
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        let set = &mut ws.pages[i].proposals.connector_readonly;
                        if !set.remove(&id_ro) {
                            set.insert(id_ro.clone());
                        }
                        cx.notify();
                    })),
            );
        }

        if let Some(docs) = safe_https_url(field(tpl, "docs_url")) {
            bar = bar.child(
                Button::new(format!("{key}-docs"))
                    .small()
                    .ghost()
                    .label("Setup guide ↗")
                    .on_click(move |_, _, cx| cx.open_url(&docs)),
            );
        }

        bar = bar.child(div().flex_1());

        let t_reject = t.clone();
        bar = bar.child(
            Button::new(format!("{key}-reject"))
                .small()
                .disabled(locked)
                .label("Decline")
                .on_click(cx.listener(move |ws, _, w, cx| {
                    ws.decide_card(i, t_reject.clone(), Reject, w, cx)
                })),
        );

        let editing = p.input.as_ref().filter(|(ticket, _)| ticket == &t);
        let approve_label = if token_needed && editing.is_none() {
            "Enter token"
        } else if token_needed {
            "Save & Connect"
        } else if field(v, "auth_kind") == "oauth" && !managed {
            "Connect with OAuth"
        } else {
            "Add connector"
        };
        let approve_possible = t.post(&p.chat, Approve, "input").is_some();
        let approve_btn = Button::new(format!("{key}-approve"));
        #[cfg(all(test, feature = "snapshots"))]
        let approve_btn = approve_btn.debug_selector(|| "Connector-Approve".into());
        bar = bar.child(
            approve_btn
                .small()
                .primary()
                .label(approve_label)
                .disabled(locked || !approve_possible || needs_review)
                .on_click(
                    cx.listener(move |ws, _, w, cx| ws.decide_card(i, t.clone(), Approve, w, cx)),
                ),
        );

        let card = style::review_panel(status_color)
            .max_w(px(self.hub.appearance.column()))
            .child(head)
            .child(panel.child(bar));
        if anchor.is_some() {
            return div().w_full().my_2().child(card).into_any_element();
        }
        div()
            .w_full()
            .flex()
            .justify_center()
            .mb_3()
            .child(card)
            .into_any_element()
    }

    pub(super) fn connector_receipt_card(
        &self,
        i: usize,
        receipt: &Receipt,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = format!("{i}-conn-receipt-{}", receipt.id);
        let cid = receipt.connector_id.clone();
        let rid = receipt.id.clone();
        let summary = if receipt.tool_count > 0 {
            format!(
                "Connected  ·  {} tools ({} Allow, {} Ask)  ·  Server-side",
                receipt.tool_count, receipt.allow_count, receipt.ask_count
            )
        } else {
            "Connected  ·  Server-side  ·  Ready for sign-in or tool probe".into()
        };
        let head = style::review_header(
            div().flex().items_center().gap_3().flex_wrap(),
            style::GREEN,
        )
        .child(style::tile(Glyph::Plug, style::GREEN, 36.))
        .child(
            div()
                .flex_1()
                .min_w(px(120.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(receipt.name.clone()),
                )
                .child(
                    div()
                        .mt(px(2.))
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(summary),
                ),
        )
        .child(style::review_status("Connected", style::GREEN))
        .child(
            Button::new(format!("{key}-dismiss"))
                .small()
                .ghost()
                .icon(Glyph::X)
                .tooltip("Dismiss receipt")
                .accessibility_label("Dismiss receipt")
                .on_click(cx.listener(move |ws, _, _, cx| {
                    ws.pages[i]
                        .proposals
                        .connector_receipts
                        .retain(|r| r.id != rid);
                    ws.pages[i].scroll.invalidate();
                    cx.notify();
                })),
        );

        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                Button::new(format!("{key}-test"))
                    .small()
                    .label("Test connection")
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        let path = format!("/api/v1/connectors/{cid}/test");
                        ws.request(Method::POST, path, None, w, cx, move |ws, res, _, cx| {
                            if let Err(e) = res {
                                ws.pages[i].proposals.error = Some(e.into());
                            }
                            cx.notify();
                        });
                    })),
            )
            .child(
                Button::new(format!("{key}-settings"))
                    .small()
                    .label("Open in Settings")
                    .on_click(cx.listener(|ws, _, w, cx| {
                        ws.hub_open("/settings?section=connectors", w, cx);
                    })),
            );
        if let Some((title, prompt)) = &receipt.suggested_task {
            let prompt = prompt.clone();
            bar = bar.child(
                Button::new(format!("{key}-wisp"))
                    .small()
                    .primary()
                    .label(format!("✦ Create background task: “{title}”"))
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.new_wisp_with_prompt(prompt.clone(), w, cx);
                    })),
            );
        }

        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(rgb(style::LINE))
            .p(px(15.))
            .child(div().text_sm().text_color(rgb(TEXT)).child(format!(
                "Available in {}. Write tools will ask before running.",
                receipt.space_label
            )))
            .child(bar);

        div()
            .w_full()
            .flex()
            .justify_center()
            .mb_3()
            .child(
                style::review_panel(style::GREEN)
                    .max_w(px(self.hub.appearance.column()))
                    .child(head)
                    .child(body),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn official_template_detection_rejects_managed_and_raw_urls() {
        let official = json!({
            "kind": "remote_http",
            "url": "https://mcp.linear.app/mcp",
            "template": { "id": "linear", "name": "Linear", "auth_mode": "dcr" }
        });
        assert!(is_official_remote(&official));

        let custom = json!({ "kind": "remote_http", "url": "https://custom.example.com/mcp" });
        assert!(!is_official_remote(&custom));

        let managed = json!({
            "kind": "desktop_stdio",
            "template": { "id": "linear" }
        });
        assert!(!is_official_remote(&managed));
    }

    #[test]
    fn receipt_summarizes_tool_policies_and_suggested_task() {
        let proposal = json!({
            "id": "prop-1",
            "name": "Sentry",
            "template": {
                "id": "sentry",
                "suggested_task": {
                    "title": "Prod error spikes",
                    "prompt": "Watch Sentry for new high-volume errors"
                }
            }
        });
        let response = json!({
            "connector": {
                "id": "conn-9",
                "name": "Sentry",
                "tools": [
                    {"name": "list_issues", "policy": "allow"},
                    {"name": "resolve_issue", "policy": "ask"}
                ]
            }
        });
        let r = receipt_from_response(&proposal, &response, "Vesper Space".into()).unwrap();
        assert_eq!(r.connector_id, "conn-9");
        assert_eq!(r.tool_count, 2);
        assert_eq!(r.allow_count, 1);
        assert_eq!(r.ask_count, 1);
        assert_eq!(
            r.suggested_task.as_ref().map(|(t, _)| t.as_str()),
            Some("Prod error spikes")
        );
    }
}
