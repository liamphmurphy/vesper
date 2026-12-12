//! WebSocket client for the `vesper serve` <-> `vesper-tui --local` handshake
//! (`WS /api/v1/chats/{id}/local-runner`).

use futures_util::{SinkExt, StreamExt};
use http::header::{HeaderName, HeaderValue};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use url::Url;
use vesper_client_api::client::{ApiAuthMethod, api_auth_header};
use vesper_proto::local_runner::{ClientFrame, LOCAL_RUNNER_WS_PATH, ServerFrame};

use crate::config::Profile;
use crate::error::{Result, TransportError};

/// Converts an `http://` or `https://` base URL into its `ws://` / `wss://`
/// equivalent. Existing `ws://` and `wss://` URLs are returned unchanged.
pub fn http_to_ws_url(base_url: &str) -> Result<Url> {
    let mut url = Url::parse(base_url.trim())?;
    match url.scheme() {
        "http" => {
            url.set_scheme("ws").map_err(|()| {
                TransportError::WebSocket(format!("cannot convert {base_url} to ws"))
            })?;
        }
        "https" => {
            url.set_scheme("wss").map_err(|()| {
                TransportError::WebSocket(format!("cannot convert {base_url} to wss"))
            })?;
        }
        "ws" | "wss" => {}
        other => {
            return Err(TransportError::WebSocket(format!(
                "unsupported URL scheme for WebSocket: {other}"
            )));
        }
    }
    Ok(url)
}

/// Builds the full WebSocket URL for `/api/v1/chats/{chat_id}/local-runner`.
pub fn build_local_runner_ws_url(base_url: &str, chat_id: &str) -> Result<Url> {
    let mut url = http_to_ws_url(base_url)?;
    let path = LOCAL_RUNNER_WS_PATH.replace("{id}", chat_id);
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

/// Builds a tungstenite HTTP upgrade request with optional Vesper auth header.
pub fn build_ws_request(ws_url: &Url, auth: Option<&ApiAuthMethod>) -> Result<http::Request<()>> {
    let mut req = ws_url
        .as_str()
        .into_client_request()
        .map_err(|e| TransportError::WebSocket(e.to_string()))?;

    if let Some(auth_method) = auth {
        let hdr = api_auth_header(auth_method.clone());
        let name = HeaderName::from_bytes(hdr.name.as_bytes())
            .map_err(|e| TransportError::WebSocket(format!("invalid auth header name: {e}")))?;
        let value = HeaderValue::from_str(&hdr.value)
            .map_err(|e| TransportError::WebSocket(format!("invalid auth header value: {e}")))?;
        req.headers_mut().insert(name, value);
    }

    Ok(req)
}

/// Async WebSocket client for the `vesper serve` local-runner protocol.
pub struct LocalRunnerWsClient {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl LocalRunnerWsClient {
    /// Connects to `WS /api/v1/chats/{chat_id}/local-runner` using a saved
    /// [`Profile`] (validating loopback rules and attaching Bearer/Cookie auth).
    pub async fn connect_profile(profile: &Profile, chat_id: &str) -> Result<Self> {
        profile.validate()?;
        let auth = profile.auth.to_api_auth();
        Self::connect(&profile.url, chat_id, auth.as_ref()).await
    }

    /// Connects to `WS /api/v1/chats/{chat_id}/local-runner` with an explicit
    /// base URL and optional [`ApiAuthMethod`].
    pub async fn connect(
        base_url: &str,
        chat_id: &str,
        auth: Option<&ApiAuthMethod>,
    ) -> Result<Self> {
        let ws_url = build_local_runner_ws_url(base_url, chat_id)?;
        let req = build_ws_request(&ws_url, auth)?;
        let (stream, _resp) = connect_async(req)
            .await
            .map_err(|e| TransportError::WebSocket(e.to_string()))?;
        Ok(Self { stream })
    }

    /// Sends a [`ClientFrame`] as a JSON text WebSocket message.
    pub async fn send(&mut self, frame: &ClientFrame) -> Result<()> {
        let raw = serde_json::to_string(frame)?;
        self.stream
            .send(Message::Text(raw.into()))
            .await
            .map_err(|e| TransportError::WebSocket(e.to_string()))
    }

    /// Receives the next [`ServerFrame`], transparently answering WebSocket
    /// `Ping` frames. Returns `Ok(None)` when the server closes the connection.
    pub async fn recv(&mut self) -> Result<Option<ServerFrame>> {
        while let Some(item) = self.stream.next().await {
            let msg = item.map_err(|e| TransportError::WebSocket(e.to_string()))?;
            match msg {
                Message::Text(text) => {
                    let frame: ServerFrame = serde_json::from_str(text.as_str())?;
                    return Ok(Some(frame));
                }
                Message::Ping(payload) => {
                    self.stream
                        .send(Message::Pong(payload))
                        .await
                        .map_err(|e| TransportError::WebSocket(e.to_string()))?;
                }
                Message::Pong(_) => {}
                Message::Close(_) => return Ok(None),
                Message::Binary(_) => {
                    return Err(TransportError::WebSocket(
                        "unexpected binary frame from local-runner server".to_string(),
                    ));
                }
                Message::Frame(_) => {}
            }
        }
        Ok(None)
    }

    /// Gracefully closes the WebSocket connection.
    pub async fn close(&mut self) -> Result<()> {
        self.stream
            .close(None)
            .await
            .map_err(|e| TransportError::WebSocket(e.to_string()))
    }
}

/// Convenience helper matching [`LocalRunnerWsClient::connect_profile`].
pub async fn connect_local_runner(profile: &Profile, chat_id: &str) -> Result<LocalRunnerWsClient> {
    LocalRunnerWsClient::connect_profile(profile, chat_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;
    use vesper_proto::local_runner::{
        RunnerPolicyDecision, RunnerPolicyMode, RunnerTurnEvent, RunnerTurnUsage, TurnOfferPayload,
    };

    #[test]
    fn url_conversion_handles_http_https_ws_and_wss() {
        assert_eq!(
            build_local_runner_ws_url("http://127.0.0.1:8000", "chat-1")
                .unwrap()
                .as_str(),
            "ws://127.0.0.1:8000/api/v1/chats/chat-1/local-runner"
        );
        assert_eq!(
            build_local_runner_ws_url("https://vesper.tailnet.ts.net:8443/", "chat-2")
                .unwrap()
                .as_str(),
            "wss://vesper.tailnet.ts.net:8443/api/v1/chats/chat-2/local-runner"
        );
        assert_eq!(
            build_local_runner_ws_url("ws://localhost:9000", "chat-3")
                .unwrap()
                .as_str(),
            "ws://localhost:9000/api/v1/chats/chat-3/local-runner"
        );
        assert_eq!(
            build_local_runner_ws_url("wss://example.com", "chat-4")
                .unwrap()
                .as_str(),
            "wss://example.com/api/v1/chats/chat-4/local-runner"
        );
        assert!(build_local_runner_ws_url("ftp://example.com", "chat-5").is_err());
    }

    #[test]
    fn ws_request_attaches_bearer_and_cookie_headers() {
        let ws_url = build_local_runner_ws_url("https://example.com", "c-1").unwrap();

        let bearer = ApiAuthMethod::Bearer {
            token: "tok-123".to_string(),
        };
        let req = build_ws_request(&ws_url, Some(&bearer)).unwrap();
        assert_eq!(
            req.headers()
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            "Bearer tok-123"
        );

        let cookie = ApiAuthMethod::Cookie {
            cookie_name: "vesper_session".to_string(),
            token: "sess-abc".to_string(),
        };
        let req = build_ws_request(&ws_url, Some(&cookie)).unwrap();
        assert_eq!(
            req.headers().get("cookie").unwrap().to_str().unwrap(),
            "vesper_session=sess-abc"
        );

        let req = build_ws_request(&ws_url, None).unwrap();
        assert!(req.headers().get("authorization").is_none());
        assert!(req.headers().get("cookie").is_none());
    }

    #[test]
    fn all_client_and_server_frames_round_trip() {
        let client_frames = vec![
            ClientFrame::Register {
                runner_id: "r-1".into(),
                cwd: "/tmp/repo".into(),
                git_root: Some("/tmp/repo".into()),
                hostname: "devbox".into(),
                backends: vec!["claude".into(), "codex".into()],
            },
            ClientFrame::Heartbeat {
                lease_id: "l-1".into(),
            },
            ClientFrame::TurnAccept {
                turn_id: "t-1".into(),
                lease_id: "l-1".into(),
            },
            ClientFrame::TurnReject {
                turn_id: "t-2".into(),
                lease_id: "l-1".into(),
                reason: "busy".into(),
            },
            ClientFrame::TurnEvents {
                turn_id: "t-1".into(),
                lease_id: "l-1".into(),
                seq: 3,
                events: vec![RunnerTurnEvent::TextDelta {
                    delta: "hello".into(),
                }],
            },
            ClientFrame::TurnComplete {
                turn_id: "t-1".into(),
                lease_id: "l-1".into(),
                session_id: Some("sess-1".into()),
                usage: RunnerTurnUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    ..Default::default()
                },
                final_text: "done".into(),
                error: None,
            },
            ClientFrame::PolicyDecision {
                turn_id: "t-1".into(),
                call_id: "c-1".into(),
                decision: RunnerPolicyDecision::AllowSession,
            },
        ];

        for frame in client_frames {
            let raw = serde_json::to_string(&frame).unwrap();
            let decoded: ClientFrame = serde_json::from_str(&raw).unwrap();
            assert_eq!(decoded, frame);
        }

        let server_frames = vec![
            ServerFrame::LeaseGranted {
                lease_id: "l-1".into(),
                chat_id: "chat-1".into(),
                ttl_sec: 30,
            },
            ServerFrame::HeartbeatAck {
                lease_id: "l-1".into(),
                ttl_sec: 30,
            },
            ServerFrame::TurnOffer(TurnOfferPayload {
                turn_id: "t-1".into(),
                run_id: "run-1".into(),
                backend: "claude".into(),
                model: Some("claude-sonnet-4-6".into()),
                prompt: "hi".into(),
                system_append: None,
                mcp_url: None,
                mcp_token: None,
                scopes: vec![],
                resume_session_id: None,
                policy_mode: RunnerPolicyMode::InteractivePrompt,
            }),
            ServerFrame::TurnEventsAck {
                turn_id: "t-1".into(),
                seq: 3,
                accepted: true,
            },
            ServerFrame::Steer {
                turn_id: "t-1".into(),
                message: "focus".into(),
            },
            ServerFrame::Interrupt {
                turn_id: "t-1".into(),
            },
            ServerFrame::Error {
                code: "already_leased".into(),
                message: "lease held".into(),
            },
        ];

        for frame in server_frames {
            let raw = serde_json::to_string(&frame).unwrap();
            let decoded: ServerFrame = serde_json::from_str(&raw).unwrap();
            assert_eq!(decoded, frame);
        }
    }

    #[tokio::test]
    async fn ws_client_round_trip_with_in_process_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(tcp).await.unwrap();

            // 1. Expect Register -> send LeaseGranted.
            let msg = ws.next().await.unwrap().unwrap();
            let reg: ClientFrame = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            assert!(matches!(reg, ClientFrame::Register { .. }));

            let granted = ServerFrame::LeaseGranted {
                lease_id: "lease-1".into(),
                chat_id: "chat-42".into(),
                ttl_sec: 30,
            };
            ws.send(Message::Text(
                serde_json::to_string(&granted).unwrap().into(),
            ))
            .await
            .unwrap();

            // 2. Expect Heartbeat, send Ping + HeartbeatAck, then expect Pong.
            let msg = ws.next().await.unwrap().unwrap();
            let hb: ClientFrame = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            assert_eq!(
                hb,
                ClientFrame::Heartbeat {
                    lease_id: "lease-1".into()
                }
            );
            ws.send(Message::Ping(vec![1, 2, 3].into())).await.unwrap();
            let ack = ServerFrame::HeartbeatAck {
                lease_id: "lease-1".into(),
                ttl_sec: 30,
            };
            ws.send(Message::Text(serde_json::to_string(&ack).unwrap().into()))
                .await
                .unwrap();

            let msg = ws.next().await.unwrap().unwrap();
            assert!(matches!(msg, Message::Pong(_)));

            // 3. Expect close.
            let _ = ws.next().await;
        });

        let base_url = format!("http://{addr}");
        let mut client = LocalRunnerWsClient::connect(&base_url, "chat-42", None)
            .await
            .unwrap();

        client
            .send(&ClientFrame::Register {
                runner_id: "tui-test".into(),
                cwd: "/workspace".into(),
                git_root: None,
                hostname: "localhost".into(),
                backends: vec!["claude".into()],
            })
            .await
            .unwrap();

        let granted = client.recv().await.unwrap().unwrap();
        assert_eq!(
            granted,
            ServerFrame::LeaseGranted {
                lease_id: "lease-1".into(),
                chat_id: "chat-42".into(),
                ttl_sec: 30,
            }
        );

        client
            .send(&ClientFrame::Heartbeat {
                lease_id: "lease-1".into(),
            })
            .await
            .unwrap();

        let ack = client.recv().await.unwrap().unwrap();
        assert_eq!(
            ack,
            ServerFrame::HeartbeatAck {
                lease_id: "lease-1".into(),
                ttl_sec: 30,
            }
        );

        client.close().await.unwrap();
        server.await.unwrap();
    }
}
