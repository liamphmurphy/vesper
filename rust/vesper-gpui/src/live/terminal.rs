//! Only the signed-in runtime constructs a socket request. A destination
//! contains identifiers, never a URL, token, shell command or host path.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use vesper_terminal::{Frame, Launch, RemoteIo};

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) enum Remote {
    Desktop {
        node: String,
        id: String,
    },
    Turn {
        node: String,
        chat: String,
        run: String,
        turn: String,
    },
}
fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
        && !matches!(s, "." | "..")
}
fn node_query(node: &str) -> String {
    if node.is_empty() {
        "local_only=true".into()
    } else {
        format!("node_id={node}")
    }
}
impl Remote {
    pub fn label(&self) -> String {
        match self {
            Self::Desktop { node, id } => format!(
                "VM · {id} · {}",
                if node.is_empty() { "server" } else { node }
            ),
            Self::Turn { node, run, .. } => {
                format!("Run · {run} · {node}")
            }
        }
    }
    fn paths(&self) -> Result<(String, Option<String>)> {
        match self {
            Self::Desktop { node, id } if id_ok(id) && (node.is_empty() || id_ok(node)) => Ok((
                format!(
                    "/api/v1/desktops/{id}/pty?cols=80&rows=24&{}",
                    node_query(node)
                ),
                None,
            )),
            Self::Turn {
                node,
                chat,
                run,
                turn,
            } if id_ok(node)
                && [chat, run, turn]
                    .iter()
                    .all(|v| uuid::Uuid::parse_str(v).is_ok()) =>
            {
                let prefix = format!("/api/v1/terminal/turns/{turn}");
                let query = format!("chat={chat}&run={run}&node={node}");
                Ok((
                    format!("{prefix}/pty?{query}"),
                    Some(format!("{prefix}?{query}")),
                ))
            }
            _ => Err("Invalid terminal destination"),
        }
    }
}

pub(crate) struct Connection(Remote, RemoteIo);

impl Client {
    pub(crate) fn terminal(&self, target: Remote) -> Launch {
        let service = self.0.downgrade();
        Launch::Remote {
            label: target.label(),
            connect: std::sync::Arc::new(move |io| {
                if let Some(tx) = service.upgrade()
                    && tx
                        .try_send(Work::Terminal(Box::new(Connection(target.clone(), io))))
                        .is_ok()
                {
                    return Ok(());
                }
                Err(std::io::Error::other("Service disconnected. Select the machine again.").into())
            }),
        }
    }

    pub(crate) async fn terminal_targets(&self) -> Result<Vec<(String, Remote)>> {
        let get = |path| self.request(Method::GET, path, None);
        let data = get("/api/v1/terminal/targets".into())
            .recv()
            .await
            .map_err(|_| "Service unavailable")??;
        if data["version"] != 1 {
            return Err("This server does not advertise native terminals");
        }
        let mut entries = vec![];
        for t in data["turns"].as_array().into_iter().flatten() {
            let Ok(target) = serde_json::from_value::<Remote>(json!({"Turn":t})) else {
                continue;
            };
            if target.paths().is_ok() {
                entries.push((format!("Step into {}", target.label()), target));
            }
        }
        let nodes = data["desktop_nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|n| n.is_empty() || id_ok(n))
            .take(32);
        let pending = nodes.map(|node| {
            let rx = get(format!("/api/v1/desktops?{}", node_query(node)));
            async move { (node, rx.recv().await) }
        });
        for (node, response) in futures_util::future::join_all(pending).await {
            let Ok(Ok(v)) = response else { continue };
            for machine in v["desktops"].as_array().into_iter().flatten() {
                let Some(id) = machine["id"].as_str().filter(|s| id_ok(s)) else {
                    continue;
                };
                if machine["state"] != "running" {
                    continue;
                }
                let target = Remote::Desktop {
                    node: node.into(),
                    id: id.into(),
                };
                let name = machine["name"].as_str().unwrap_or_default();
                entries.push((format!("{} · {name}", target.label()), target));
            }
        }
        Ok(entries)
    }
}
impl Connection {
    pub(super) async fn run(mut self, app: &VesperAppRuntime) {
        let cancel = self.1.cancelled.clone();
        let result = tokio::select! {biased;
            ()=cancel.closed()=>return,
            result=self.stream(app)=>result,
        };
        if let Err(reason) = result {
            self.1.fail(reason);
        }
    }

    async fn stream(&mut self, app: &VesperAppRuntime) -> Result<()> {
        let (path, prepare) = self.0.paths()?;
        if let Some(path) = prepare {
            let ready = request(app, Method::POST, &path, None)
                .await
                .map_err(|_| "Run unavailable. Check access and refresh destinations.")?;
            if ready["ready"] != true {
                return Err("The runner is not ready.");
            }
        }
        let http = app.http();
        let mut url = url::Url::parse(http.base_url())
            .and_then(|u| u.join(&path))
            .map_err(|_| "Invalid service address")?;
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" => "ws",
            _ => return Err("Invalid service protocol"),
        };
        url.set_scheme(scheme)
            .map_err(|_| "Invalid terminal address")?;
        let req = vesper_transport::ws::build_ws_request(&url, http.auth())
            .map_err(|_| "Cannot prepare terminal credentials")?;
        let (mut socket, _) = timeout(Duration::from_secs(15), connect_async(req))
            .await
            .map_err(|_| "Connection timed out")?
            .map_err(|_| "Attachment refused. Check access and destination status.")?;
        self.1.connected();
        loop {
            tokio::select! {
                msg=socket.next()=>match msg{
                    Some(Ok(Message::Binary(bytes)))=>self.1.receive(&bytes),
                    Some(Ok(Message::Text(s)))=>self.1.receive(s.as_bytes()),
                    Some(Ok(Message::Ping(_) | Message::Pong(_)))=>{},
                    _=>return Ok(()),
                },
                input=self.1.frames.recv()=>{
                    let msg=match input{
                        Ok(Frame::Input(bytes))=>Message::Binary(bytes.into()),
                        Ok(Frame::Resize(c,r))=>Message::Text(vesper_client_workbenches::engineering::tools::dev_terminal::resize_message(c.into(),r.into()).into()),
                        Err(_)=>return Ok(()),
                    };
                    timeout(Duration::from_secs(8),socket.send(msg)).await.map_err(|_|"Connection stalled. Input discarded.")?
                        .map_err(|_|"Disconnected. Input discarded.")?;
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_targets_pin_node_and_reject_injected_paths() {
        let desktop = |node: &str, id: &str| Remote::Desktop {
            node: node.into(),
            id: id.into(),
        };
        assert!(
            desktop("", "dev")
                .paths()
                .unwrap()
                .0
                .ends_with("local_only=true")
        );
        assert!(
            desktop("node-4", "dev")
                .paths()
                .unwrap()
                .0
                .ends_with("node_id=node-4")
        );
        assert!(desktop("node&x=1", "dev").paths().is_err());
        assert!(desktop("node", "../escape").paths().is_err());
    }

    #[tokio::test]
    async fn terminal_targets_wire_sends_actual_size_and_drops_late_input() {
        use vesper_terminal::{Session, Status, dimensions, text};
        timeout(Duration::from_secs(5), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let http =
                VesperHttpClient::new(format!("http://{}", listener.local_addr().unwrap()), None)
                    .unwrap();
            let app = VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
            let (s, io) = Session::remote(dimensions(93, 28)).unwrap();
            assert!(s.send(b"premature").is_err());
            let connection = Connection(
                Remote::Desktop {
                    node: "node-1".into(),
                    id: "dev".into(),
                },
                io,
            );
            let peer = async {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
                assert_eq!(
                    serde_json::from_str::<Value>(&msg).unwrap(),
                    json!({"type":"resize","cols":93,"rows":28})
                );
                s.send(b"echo").unwrap();
                assert_eq!(
                    ws.next().await.unwrap().unwrap().into_data().as_ref(),
                    b"echo"
                );
                ws.send(Message::Binary(b"ready".to_vec().into()))
                    .await
                    .unwrap();
                ws.close(None).await.unwrap();
            };
            tokio::join!(connection.run(&app), peer);
            assert!(s.inspect(text).contains("ready"));
            assert!(matches!(s.status(), Status::Failed(_)));
            assert!(s.send(b"late").is_err());
        })
        .await
        .unwrap();
    }
}
