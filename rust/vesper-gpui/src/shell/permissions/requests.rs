use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Tool,
    Execution,
    Connector,
    Secret,
}

pub(super) const KINDS: [Kind; 4] = [Kind::Tool, Kind::Execution, Kind::Connector, Kind::Secret];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Deny,
    Once,
    InChat,
    AllInChat,
    WithPrompts,
    WithAuto,
    Unrestricted,
    Always,
}

pub(super) fn valid(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Kind {
    fn resource(self) -> &'static str {
        match self {
            Self::Tool => "tool-approvals",
            Self::Execution => "execution-proposals",
            Self::Connector => "connector-approvals",
            Self::Secret => "api-secret-approvals",
        }
    }

    pub(super) fn list(self, chat: &str) -> String {
        format!("/api/v1/chats/{chat}/{}", self.resource())
    }

    pub(super) fn pending(self, chat: &str, mut response: Value) -> Option<Vec<Value>> {
        let key = if self == Self::Execution {
            "proposals"
        } else {
            "approvals"
        };
        let mut rows = std::mem::take(response.get_mut(key)?.as_array_mut()?);
        rows.retain(|v| {
            v["id"].as_str().is_some_and(valid)
                && (v["chat_id"] == chat || (self != Self::Execution && v["chat_id"].is_null()))
                && (v["state"] == "pending"
                    || (matches!(self, Self::Connector | Self::Secret) && v["state"].is_null()))
        });
        Some(rows)
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Card {
    pub kind: Kind,
    pub data: Value,
    pub execution: Value,
}

impl Card {
    pub(super) fn host(&self) -> bool {
        matches!(
            self.execution["current_backend"].as_str(),
            Some("host" | "contained")
        )
    }

    pub(super) fn post(&self, chat: &str, choice: Choice) -> Option<(String, Option<Value>)> {
        use Choice::*;
        let v = &self.data;
        let id = v["id"].as_str().filter(|s| valid(s))?;
        if !valid(chat) || (!v["chat_id"].is_null() && v["chat_id"] != chat) {
            return None;
        }
        let request = match self.kind {
            Kind::Tool => {
                let path = format!("/api/v1/approvals/{id}");
                if v["state"] != "pending" {
                    return None;
                }
                if choice == Deny {
                    return Some((format!("{path}/deny"), None));
                }
                if !v["action_detail"].is_object()
                    || !v["action_summary"].is_string()
                    || !v["risk_summary"].is_string()
                {
                    return None;
                }
                let body = match choice {
                    Once => None,
                    InChat
                        if self.host()
                            && v["command_kind"].is_null()
                            && v["allow_in_chat_label"]
                                .as_str()
                                .is_some_and(|s| !s.trim().is_empty()) =>
                    {
                        Some(json!({"allow_in_chat":true}))
                    }
                    AllInChat
                        if self.host()
                            && (v["command_kind"].is_null() || v["command_kind"] == "install") =>
                    {
                        Some(json!({"allow_all_in_chat":true}))
                    }
                    _ => return None,
                };
                (format!("{path}/approve"), body)
            }
            Kind::Execution => {
                if v["state"] != "pending" || v["chat_id"] != chat {
                    return None;
                }
                let body = match choice {
                    Deny => json!({"decision":"decline"}),
                    WithPrompts | WithAuto | Unrestricted
                        if matches!(v["backend"].as_str(), Some("host" | "contained"))
                            && v["reason"].is_string() =>
                    {
                        let mode = match choice {
                            WithPrompts => "prompt",
                            WithAuto => "auto",
                            _ => "yolo",
                        };
                        json!({"decision":"approve","approval_mode":mode})
                    }
                    _ => return None,
                };
                (format!("{}/{id}", self.kind.list(chat)), Some(body))
            }
            Kind::Connector | Kind::Secret => {
                if !v["state"].is_null() && v["state"] != "pending" {
                    return None;
                }
                let connector = self.kind == Kind::Connector;
                if choice != Deny {
                    let complete = if connector {
                        v["connector_name"].is_string()
                            && v["tool"].is_string()
                            && v["arguments"].is_object()
                    } else {
                        [
                            "method",
                            "url",
                            "secret_name",
                            "secret_handle",
                            "placement",
                            "placement_key",
                            "body",
                        ]
                        .iter()
                        .all(|k| v[*k].is_string())
                            && v["headers"].is_object()
                    };
                    if !complete {
                        return None;
                    }
                }
                let read = v["method"].as_str().is_some_and(|s| {
                    matches!(s.trim().to_ascii_uppercase().as_str(), "GET" | "HEAD")
                });
                let decision = match choice {
                    Deny => "deny",
                    Once => "allow",
                    Always if connector || read => "always",
                    _ => return None,
                };
                (
                    format!("/api/v1/{}/{id}", self.kind.resource()),
                    Some(json!({"decision":decision})),
                )
            }
        };
        Some(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Choice::*;

    fn card(kind: Kind, data: Value) -> Card {
        Card {
            kind,
            data,
            execution: Value::Null,
        }
    }

    #[test]
    fn chat_lists_and_pending_filter() {
        assert_eq!(
            KINDS.map(|k| k.list("chat")),
            [
                "/api/v1/chats/chat/tool-approvals",
                "/api/v1/chats/chat/execution-proposals",
                "/api/v1/chats/chat/connector-approvals",
                "/api/v1/chats/chat/api-secret-approvals",
            ]
        );
        let proposal = json!({"id":"p","chat_id":"chat","state":"pending"});
        assert_eq!(
            Kind::Execution.pending(
                "chat",
                json!({"proposals":[
                    proposal, {"id":"q","chat_id":"chat","state":"superseded"},
                    {"id":"p","chat_id":"other","state":"pending"}
                ]})
            ),
            Some(vec![proposal])
        );
        assert_eq!(
            Kind::Tool.pending("chat", json!({"approvals":[{"id":"t","state":"expired"}]})),
            Some(vec![])
        );
        assert!(Kind::Connector.pending("chat", json!({})).is_none());
    }

    #[test]
    fn host_scopes_are_explicit_and_sudo_only_acknowledges() {
        let mut c = card(
            Kind::Tool,
            json!({"id":"t","state":"pending","action_summary":"Run","action_detail":{},"risk_summary":"","allow_in_chat_label":"npm test"}),
        );
        assert_eq!(
            c.post("chat", Deny),
            Some(("/api/v1/approvals/t/deny".into(), None))
        );
        let approve = "/api/v1/approvals/t/approve".to_owned();
        assert_eq!(c.post("chat", Once), Some((approve.clone(), None)));
        assert!(c.post("chat", InChat).is_none());
        assert!(c.post("chat", AllInChat).is_none());
        c.execution = json!({"current_backend":"host"});
        assert_eq!(
            c.post("chat", InChat),
            Some((approve.clone(), Some(json!({"allow_in_chat":true}))))
        );
        c.data["command_kind"] = json!("install");
        assert!(c.post("chat", InChat).is_none());
        assert_eq!(
            c.post("chat", AllInChat),
            Some((approve.clone(), Some(json!({"allow_all_in_chat":true}))))
        );
        c.data["command_kind"] = json!("sudo");
        assert!(c.post("chat", AllInChat).is_none());
        assert!(c.post("chat", InChat).is_none());
        assert_eq!(c.post("chat", Once), Some((approve, None)));
        c.data["state"] = json!("approved");
        assert!(c.post("chat", Once).is_none());
    }

    #[test]
    fn execution_does_not_inherit_requested_access() {
        let c = card(
            Kind::Execution,
            json!({"id":"p","chat_id":"chat","state":"pending","backend":"contained","reason":"Build","approval_mode":"yolo"}),
        );
        for (choice, body) in [
            (Deny, json!({"decision":"decline"})),
            (
                WithPrompts,
                json!({"decision":"approve","approval_mode":"prompt"}),
            ),
            (
                WithAuto,
                json!({"decision":"approve","approval_mode":"auto"}),
            ),
            (
                Unrestricted,
                json!({"decision":"approve","approval_mode":"yolo"}),
            ),
        ] {
            assert_eq!(
                c.post("chat", choice),
                Some((
                    "/api/v1/chats/chat/execution-proposals/p".into(),
                    Some(body)
                ))
            );
        }
        assert!(c.post("other", WithPrompts).is_none());
        assert!(c.post("chat", Once).is_none());
    }

    #[test]
    fn connector_and_secret_send_only_the_decision() {
        let connector = card(
            Kind::Connector,
            json!({"id":"c","connector_name":"Test","tool":"list","arguments":{"x":1}}),
        );
        let mut secret = card(
            Kind::Secret,
            json!({"id":"s","secret_name":"Test","secret_handle":"test","placement":"header","placement_key":"X-Key","method":"GET","url":"https://example.invalid","headers":{},"body":"payload"}),
        );
        for (c, path) in [
            (&connector, "/api/v1/connector-approvals/c"),
            (&secret, "/api/v1/api-secret-approvals/s"),
        ] {
            for (choice, decision) in [(Deny, "deny"), (Once, "allow"), (Always, "always")] {
                assert_eq!(
                    c.post("chat", choice),
                    Some((path.into(), Some(json!({"decision":decision}))))
                );
            }
        }
        secret.data["method"] = json!(" head ");
        assert!(secret.post("chat", Always).is_some());
        for method in ["POST", "PUT", "DELETE", "OPTIONS"] {
            secret.data["method"] = json!(method);
            assert!(secret.post("chat", Always).is_none());
            assert!(secret.post("chat", Once).is_some());
        }
        secret.data["id"] = json!("../bad");
        assert!(secret.post("chat", Once).is_none());
    }
}
