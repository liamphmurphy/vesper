//! The operator pins each exact model to a node-local OpenAI-compatible
//! listener. Neither the harness nor the server supplies a URL or credentials.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use vesper_node::{BoxNodeFuture, NodeJobContext, NodeJobHandler, NodeJobRegistry, NodeLinkConfig};
use vesper_proto::runner_node::{NodeJobKind, NodeJobRequest, NodeJobResult};
use vesper_runner::localmodel::{
    ChatCompletionRequest, ChatMessage, Client, locality::mesh_inference_model,
};

use crate::node_jobs::{err_result, ok_result};

pub(super) fn configure(
    cfg: &mut NodeLinkConfig,
    registry: &mut NodeJobRegistry,
) -> anyhow::Result<()> {
    let Some(raw) = std::env::var_os("VESPER_MESH_MODELS") else {
        return Ok(());
    };
    install(cfg, registry, &raw.to_string_lossy())
}

fn install(
    cfg: &mut NodeLinkConfig,
    registry: &mut NodeJobRegistry,
    raw: &str,
) -> anyhow::Result<()> {
    let ports: BTreeMap<String, u16> = serde_json::from_str(raw)?;
    if ports.is_empty() {
        return Ok(());
    }
    anyhow::ensure!(
        ports
            .iter()
            .all(|(cap, port)| *port != 0 && mesh_inference_model(cap).is_some()),
        "VESPER_MESH_MODELS requires exact inference:<kind>:<model> keys and nonzero ports"
    );
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(85))
        .build()?;
    cfg.capabilities.extend(ports.keys().cloned());
    cfg.capabilities
        .push(NodeJobKind::Inference.capability().into());
    registry.register(
        NodeJobKind::Inference,
        Arc::new(Handler {
            ports,
            client: Client::new(Some(http)),
        }),
    );
    Ok(())
}

struct Handler {
    ports: BTreeMap<String, u16>,
    client: Client,
}

impl Handler {
    fn completion(&self, req: &NodeJobRequest) -> Option<ChatCompletionRequest> {
        let cap = req.payload["capability"].as_str()?;
        let port = self.ports.get(cap)?;
        let prompt = req.payload["prompt"].as_str()?;
        if !req.secrets.is_empty() || prompt.trim().is_empty() || prompt.len() > 32768 {
            return None;
        }
        Some(ChatCompletionRequest {
            base_url: format!("http://127.0.0.1:{port}"),
            model: mesh_inference_model(cap)?,
            messages: vec![ChatMessage {
                role: "user".into(),
                content: prompt.into(),
                ..Default::default()
            }],
            max_tokens: 2048,
            ..Default::default()
        })
    }
}

impl NodeJobHandler for Handler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let completion = self.completion(&req);
        let client = self.client.clone();
        Box::pin(async move {
            let Some(completion) = completion else {
                return err_result(&req, "invalid inference request");
            };
            match client
                .chat_completion_stream(&completion, &mut |_| {}, &ctx.cancel)
                .await
            {
                Ok(result) => ok_result(
                    &req,
                    serde_json::json!({"content":result.content,"usage":result.usage}),
                ),
                Err(_) if ctx.cancel.is_cancelled() => err_result(&req, "cancelled"),
                Err(_) => err_result(&req, "local inference failed"),
            }
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn mesh_inference_registry_pins_loopback_and_model() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut cfg = NodeLinkConfig::new("http://localhost", "token", "runner");
        let mut registry = NodeJobRegistry::new();
        install(&mut cfg, &mut registry, "{}").unwrap();
        assert!(registry.get(NodeJobKind::Inference).is_none());
        assert!(
            install(
                &mut cfg,
                &mut registry,
                r#"{"inference:apple_foundation:x":1234}"#
            )
            .is_err()
        );
        let cap = "inference:ollama:qwen:32b";
        install(
            &mut cfg,
            &mut registry,
            &serde_json::json!({(cap):listener.local_addr().unwrap().port()}).to_string(),
        )
        .unwrap();
        assert!(cfg.capabilities.contains(&cap.to_owned()));
        assert!(cfg.capabilities.contains(&"job:inference".to_string()));
        let handler = registry.get(NodeJobKind::Inference).unwrap();
        let call = |selector: &str| {
            let ctx = NodeJobContext::new(
                "id".into(),
                NodeJobKind::Inference,
                Default::default(),
                mpsc::unbounded_channel().1,
                mpsc::unbounded_channel().0,
            );
            handler.handle(ctx,NodeJobRequest {
                job_id:"id".into(),workspace_id:"ws".into(),kind:NodeJobKind::Inference,
                payload:serde_json::json!({"capability":selector,"prompt":"hello","base_url":"https://example.invalid"}),
                secrets:Default::default(),
            })
        };
        assert!(!call("inference:ollama:qwen:7b").await.ok);
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = Vec::new();
            while !String::from_utf8_lossy(&data).contains("qwen:32b") {
                assert!(socket.read_buf(&mut data).await.unwrap() > 0);
            }
            assert!(data.starts_with(b"POST /v1/chat/completions "));
            let body = r#"{"choices":[{"message":{"content":"world"}}]}"#;
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        });
        let result = call(cap).await;
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(result.output["content"], "world");
        server.await.unwrap();
    }
}
