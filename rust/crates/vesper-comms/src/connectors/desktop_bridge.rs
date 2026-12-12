//! Desktop plugin bridge (`desktop_stdio`).
//!
//! Tracks live desktop host sessions per `(workspace_id, user_id)` and routes
//! JSON-RPC-like control/tool requests to a connected desktop app over an
//! outbound `DesktopServerFrame` channel, correlating replies via `request_id`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::connectors::{CallToolResult, LaunchSpec, Tool, classify_tool};
use super::stdio::LogLine;

const SESSION_CHANNEL_CAPACITY: usize = 64;
const PROBE_RPC_TIMEOUT: Duration = Duration::from_secs(20);
const CALL_RPC_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const CONTROL_RPC_TIMEOUT: Duration = Duration::from_secs(20);

/// State of a single managed plugin reported by a connected desktop host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPluginState {
    pub connector_id: String,
    pub slug: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_error: String,
}

/// Frames sent from a desktop client to the Vesper server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DesktopClientFrame {
    Hello {
        device_id: String,
        host_name: String,
        platform: String,
        #[serde(default)]
        worktree_paths: HashMap<String, String>,
        #[serde(default)]
        plugin_states: Vec<DesktopPluginState>,
    },
    Heartbeat {
        #[serde(default)]
        worktree_paths: HashMap<String, String>,
        #[serde(default)]
        plugin_states: Vec<DesktopPluginState>,
    },
    RpcResponse {
        request_id: Uuid,
        ok: bool,
        #[serde(default)]
        result: Option<Value>,
        #[serde(default)]
        error: Option<String>,
    },
}

/// Frames sent from the Vesper server to a desktop client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DesktopServerFrame {
    Welcome {
        session_id: Uuid,
    },
    RpcRequest {
        request_id: Uuid,
        method: String,
        payload: Value,
    },
}

/// Snapshot of a connected desktop host for UI / routing decisions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectedHostInfo {
    pub device_id: String,
    pub host_name: String,
    pub platform: String,
    pub online: bool,
    pub connected_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    #[serde(default)]
    pub worktree_paths: HashMap<String, String>,
    #[serde(default)]
    pub plugin_states: Vec<DesktopPluginState>,
}

struct DesktopSession {
    workspace_id: Uuid,
    user_id: Uuid,
    info: ConnectedHostInfo,
    tx: mpsc::Sender<DesktopServerFrame>,
}

#[derive(Default)]
struct BridgeState {
    sessions: HashMap<Uuid, DesktopSession>,
    pending: HashMap<Uuid, oneshot::Sender<Result<Value, String>>>,
}

/// In-memory router between server-side connector calls and connected desktop hosts.
#[derive(Default)]
pub struct DesktopPluginBridge {
    state: StdMutex<BridgeState>,
}

impl DesktopPluginBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a newly connected desktop session and enqueues a `Welcome` frame.
    pub fn register_session(
        &self,
        ws: Uuid,
        user: Uuid,
        device_id: String,
        host_name: String,
        platform: String,
    ) -> (Uuid, mpsc::Receiver<DesktopServerFrame>) {
        let session_id = Uuid::now_v7();
        let (tx, rx) = mpsc::channel(SESSION_CHANNEL_CAPACITY);
        let now = Utc::now();
        let info = ConnectedHostInfo {
            device_id: device_id.clone(),
            host_name,
            platform,
            online: true,
            connected_at: now,
            last_seen_at: now,
            worktree_paths: HashMap::new(),
            plugin_states: Vec::new(),
        };

        let _ = tx.try_send(DesktopServerFrame::Welcome { session_id });

        let mut st = lock_unpoisoned(&self.state);
        if !device_id.is_empty() {
            st.sessions.retain(|_, s| {
                !(s.workspace_id == ws && s.user_id == user && s.info.device_id == device_id)
            });
        }
        st.sessions.insert(
            session_id,
            DesktopSession {
                workspace_id: ws,
                user_id: user,
                info,
                tx,
            },
        );
        (session_id, rx)
    }

    /// Removes a disconnected desktop session.
    pub fn unregister_session(&self, session_id: Uuid) {
        let mut st = lock_unpoisoned(&self.state);
        st.sessions.remove(&session_id);
    }

    /// Processes an inbound frame from a connected desktop session.
    pub fn handle_client_frame(&self, session_id: Uuid, frame: DesktopClientFrame) {
        let mut st = lock_unpoisoned(&self.state);
        match frame {
            DesktopClientFrame::Hello {
                device_id,
                host_name,
                platform,
                worktree_paths,
                plugin_states,
            } => {
                if let Some(sess) = st.sessions.get_mut(&session_id) {
                    sess.info.device_id = device_id;
                    sess.info.host_name = host_name;
                    sess.info.platform = platform;
                    sess.info.worktree_paths = worktree_paths;
                    sess.info.plugin_states = plugin_states;
                    sess.info.last_seen_at = Utc::now();
                    sess.info.online = true;
                }
            }
            DesktopClientFrame::Heartbeat {
                worktree_paths,
                plugin_states,
            } => {
                if let Some(sess) = st.sessions.get_mut(&session_id) {
                    sess.info.worktree_paths = worktree_paths;
                    sess.info.plugin_states = plugin_states;
                    sess.info.last_seen_at = Utc::now();
                    sess.info.online = true;
                }
            }
            DesktopClientFrame::RpcResponse {
                request_id,
                ok,
                result,
                error,
            } => {
                if let Some(waiter) = st.pending.remove(&request_id) {
                    let payload = if ok {
                        Ok(result.unwrap_or(Value::Null))
                    } else {
                        Err(error.unwrap_or_else(|| "desktop RPC failed".to_string()))
                    };
                    let _ = waiter.send(payload);
                }
            }
        }
    }

    /// Lists all connected desktop hosts for `(ws, user)`.
    pub fn list_hosts(&self, ws: Uuid, user: Uuid) -> Vec<ConnectedHostInfo> {
        let st = lock_unpoisoned(&self.state);
        let mut out: Vec<ConnectedHostInfo> = st
            .sessions
            .values()
            .filter(|s| s.workspace_id == ws && s.user_id == user && !s.tx.is_closed())
            .map(|s| s.info.clone())
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.last_seen_at));
        out
    }

    /// Returns the matching online desktop host for `(ws, user)`.
    /// When `device_id_or_empty` is empty, returns the most recently seen host.
    pub fn is_host_online(
        &self,
        ws: Uuid,
        user: Uuid,
        device_id_or_empty: &str,
    ) -> Option<ConnectedHostInfo> {
        let st = lock_unpoisoned(&self.state);
        let candidates = st
            .sessions
            .values()
            .filter(|s| s.workspace_id == ws && s.user_id == user && !s.tx.is_closed());
        if !device_id_or_empty.is_empty() {
            candidates
                .filter(|s| s.info.device_id == device_id_or_empty)
                .max_by_key(|s| s.info.last_seen_at)
                .map(|s| s.info.clone())
        } else {
            candidates
                .max_by_key(|s| s.info.last_seen_at)
                .map(|s| s.info.clone())
        }
    }

    /// Returns `(host_info, plugin_state)` if any connected host for `(ws, user)`
    /// reports state for `connector_id`.
    pub fn plugin_state(
        &self,
        ws: Uuid,
        user: Uuid,
        connector_id: Uuid,
    ) -> Option<(ConnectedHostInfo, DesktopPluginState)> {
        let target = connector_id.to_string();
        let st = lock_unpoisoned(&self.state);
        for sess in st
            .sessions
            .values()
            .filter(|s| s.workspace_id == ws && s.user_id == user && !s.tx.is_closed())
        {
            if let Some(ps) = sess
                .info
                .plugin_states
                .iter()
                .find(|p| p.connector_id == target)
            {
                return Some((sess.info.clone(), ps.clone()));
            }
        }
        None
    }

    /// Sends an RPC request to the preferred (or any online) desktop host for `(ws, user)`.
    /// Fails fast with `AppError::conflict` if no desktop host is online.
    pub async fn send_rpc(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, AppError> {
        let (val, _) = self
            .send_rpc_with_host(ws, user, preferred_device_id, method, payload, timeout)
            .await?;
        Ok(val)
    }

    /// Like [`Self::send_rpc`], also returning the [`ConnectedHostInfo`] that
    /// handled the request.
    pub async fn send_rpc_with_host(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        method: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<(Value, ConnectedHostInfo), AppError> {
        let request_id = Uuid::now_v7();
        let (tx, rx, host_info) = {
            let mut st = lock_unpoisoned(&self.state);
            let preferred = preferred_device_id.filter(|s| !s.is_empty());

            let chosen = preferred
                .and_then(|did| {
                    st.sessions
                        .values()
                        .filter(|s| {
                            s.workspace_id == ws
                                && s.user_id == user
                                && !s.tx.is_closed()
                                && s.info.device_id == did
                        })
                        .max_by_key(|s| s.info.last_seen_at)
                })
                .or_else(|| {
                    st.sessions
                        .values()
                        .filter(|s| s.workspace_id == ws && s.user_id == user && !s.tx.is_closed())
                        .max_by_key(|s| s.info.last_seen_at)
                });

            let Some(sess) = chosen else {
                let host_label = preferred.unwrap_or("desktop");
                return Err(AppError::conflict(format!(
                    "Desktop host '{host_label}' is offline; host tools are paused. Fall back to headless microVM checks or wait until the desktop host reconnects."
                )));
            };

            let tx = sess.tx.clone();
            let info = sess.info.clone();
            let (resp_tx, resp_rx) = oneshot::channel();
            st.pending.insert(request_id, resp_tx);
            (tx, resp_rx, info)
        };

        let frame = DesktopServerFrame::RpcRequest {
            request_id,
            method: method.to_string(),
            payload,
        };

        if tx.send(frame).await.is_err() {
            let mut st = lock_unpoisoned(&self.state);
            st.pending.remove(&request_id);
            let host_label = if host_info.host_name.is_empty() {
                "desktop"
            } else {
                &host_info.host_name
            };
            return Err(AppError::conflict(format!(
                "Desktop host '{host_label}' is offline; host tools are paused. Fall back to headless microVM checks or wait until the desktop host reconnects."
            )));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok((val, host_info)),
            Ok(Ok(Err(err_msg))) => Err(AppError::internal(err_msg)),
            Ok(Err(_)) => Err(AppError::internal(
                "desktop host closed RPC channel before responding",
            )),
            Err(_) => {
                let mut st = lock_unpoisoned(&self.state);
                st.pending.remove(&request_id);
                Err(AppError::internal(format!(
                    "desktop host RPC '{method}' timed out"
                )))
            }
        }
    }

    // ---- Typed RPC helpers ----

    /// Lists a plugin's tools on the desktop host. `connector` is the saved
    /// connector's `(id, slug)`: the host then reuses its running process and
    /// keeps the bundle where later launches look for it. `None` probes an
    /// unsaved spec in a throwaway process.
    #[allow(clippy::too_many_arguments)]
    pub async fn probe(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        connector: Option<(Uuid, &str)>,
        source_type: &str,
        spec: &LaunchSpec,
        bundle_sha256: Option<&str>,
        bundle_files: Option<&BTreeMap<String, String>>,
    ) -> Result<(Vec<Tool>, ConnectedHostInfo), AppError> {
        let mut payload = json!({
            "source_type": source_type,
            "launch_spec": spec,
            "bundle_sha256": bundle_sha256.unwrap_or(""),
            "bundle_files": bundle_files,
        });
        if let Some((connector_id, slug)) = connector {
            payload["connector_id"] = json!(connector_id.to_string());
            payload["slug"] = json!(slug);
        }
        let (val, host) = self
            .send_rpc_with_host(
                ws,
                user,
                preferred_device_id,
                "plugin.probe",
                payload,
                PROBE_RPC_TIMEOUT,
            )
            .await?;
        let tools = parse_desktop_tools(&val)?;
        Ok((tools, host))
    }

    /// Calls a tool on the desktop host. `bundle` is the active `(sha256, files)`
    /// for scripted bundles, so a host that has to launch the plugin (after a
    /// relaunch, or one that never received this version) can write it first.
    #[allow(clippy::too_many_arguments)]
    pub async fn call_tool(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        connector_id: Uuid,
        slug: &str,
        source_type: &str,
        spec: &LaunchSpec,
        bundle: Option<(&str, &BTreeMap<String, String>)>,
        tool: &str,
        args: Value,
    ) -> Result<(CallToolResult, ConnectedHostInfo), AppError> {
        let payload = json!({
            "connector_id": connector_id.to_string(),
            "slug": slug,
            "source_type": source_type,
            "launch_spec": spec,
            "bundle_sha256": bundle.map_or("", |(sha, _)| sha),
            "bundle_files": bundle.map(|(_, files)| files),
            "tool": tool,
            "arguments": args,
        });
        let (val, host) = self
            .send_rpc_with_host(
                ws,
                user,
                preferred_device_id,
                "plugin.call_tool",
                payload,
                CALL_RPC_TIMEOUT,
            )
            .await?;
        let res: CallToolResult = serde_json::from_value(val).map_err(AppError::internal)?;
        Ok((res, host))
    }

    pub async fn stop(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        connector_id: Uuid,
    ) -> Result<Value, AppError> {
        self.send_rpc(
            ws,
            user,
            preferred_device_id,
            "plugin.stop",
            json!({ "connector_id": connector_id.to_string() }),
            CONTROL_RPC_TIMEOUT,
        )
        .await
    }

    /// Restarts a plugin on the desktop host. `bundle` is as for [`Self::call_tool`].
    #[allow(clippy::too_many_arguments)]
    pub async fn restart(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        connector_id: Uuid,
        source_type: &str,
        spec: &LaunchSpec,
        bundle: Option<(&str, &BTreeMap<String, String>)>,
    ) -> Result<Value, AppError> {
        self.send_rpc(
            ws,
            user,
            preferred_device_id,
            "plugin.restart",
            json!({
                "connector_id": connector_id.to_string(),
                "source_type": source_type,
                "launch_spec": spec,
                "bundle_sha256": bundle.map_or("", |(sha, _)| sha),
                "bundle_files": bundle.map(|(_, files)| files),
            }),
            CONTROL_RPC_TIMEOUT,
        )
        .await
    }

    pub async fn logs(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        connector_id: Uuid,
    ) -> Result<Vec<LogLine>, AppError> {
        let val = self
            .send_rpc(
                ws,
                user,
                preferred_device_id,
                "plugin.logs",
                json!({ "connector_id": connector_id.to_string() }),
                CONTROL_RPC_TIMEOUT,
            )
            .await?;
        if let Some(lines_val) = val.get("lines") {
            serde_json::from_value(lines_val.clone()).map_err(AppError::internal)
        } else if val.is_array() {
            serde_json::from_value(val).map_err(AppError::internal)
        } else {
            Ok(Vec::new())
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn deploy_bundle(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        connector_id: Uuid,
        version: i32,
        sha256: &str,
        source_type: &str,
        spec: &LaunchSpec,
        files: &BTreeMap<String, String>,
    ) -> Result<ConnectedHostInfo, AppError> {
        let (_, host) = self
            .send_rpc_with_host(
                ws,
                user,
                preferred_device_id,
                "plugin.deploy_bundle",
                json!({
                    "connector_id": connector_id.to_string(),
                    "version": version,
                    "sha256": sha256,
                    "source_type": source_type,
                    "launch_spec": spec,
                    "files": files,
                }),
                CONTROL_RPC_TIMEOUT,
            )
            .await?;
        Ok(host)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn rollback_bundle(
        &self,
        ws: Uuid,
        user: Uuid,
        preferred_device_id: Option<&str>,
        connector_id: Uuid,
        version: i32,
        sha256: &str,
        source_type: &str,
        spec: &LaunchSpec,
        files: &BTreeMap<String, String>,
    ) -> Result<ConnectedHostInfo, AppError> {
        let (_, host) = self
            .send_rpc_with_host(
                ws,
                user,
                preferred_device_id,
                "plugin.rollback_bundle",
                json!({
                    "connector_id": connector_id.to_string(),
                    "version": version,
                    "sha256": sha256,
                    "source_type": source_type,
                    "launch_spec": spec,
                    "files": files,
                }),
                CONTROL_RPC_TIMEOUT,
            )
            .await?;
        Ok(host)
    }
}

#[derive(Debug, Deserialize)]
struct DesktopToolEntry {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, alias = "inputSchema")]
    input_schema: Option<Value>,
    #[serde(default)]
    write: Option<bool>,
    #[serde(default)]
    policy: Option<String>,
    #[serde(default)]
    annotations: Option<DesktopToolAnnotations>,
}

#[derive(Debug, Deserialize)]
struct DesktopToolAnnotations {
    #[serde(default, rename = "readOnlyHint")]
    read_only_hint: Option<bool>,
}

fn parse_desktop_tools(val: &Value) -> Result<Vec<Tool>, AppError> {
    let raw_list = if let Some(arr) = val.get("tools") {
        arr.clone()
    } else if val.is_array() {
        val.clone()
    } else {
        Value::Array(Vec::new())
    };
    let entries: Vec<DesktopToolEntry> =
        serde_json::from_value(raw_list).map_err(AppError::internal)?;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let ro = entry
            .annotations
            .as_ref()
            .and_then(|a| a.read_only_hint)
            .or_else(|| entry.write.map(|w| !w));
        let mut tool = classify_tool(entry.name, entry.description, entry.input_schema, ro);
        if let Some(p) = entry.policy
            && !p.is_empty()
        {
            tool.policy = p;
        }
        out.push(tool);
    }
    Ok(out)
}

fn lock_unpoisoned<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn desktop_bridge_session_rpc_roundtrip_and_offline_conflict() {
        let bridge = Arc::new(DesktopPluginBridge::new());
        let ws = Uuid::now_v7();
        let user = Uuid::now_v7();

        // Offline fails fast with conflict error.
        let offline_err = bridge
            .send_rpc(
                ws,
                user,
                Some("macbook-pro"),
                "plugin.probe",
                json!({}),
                Duration::from_secs(1),
            )
            .await
            .unwrap_err();
        let msg = offline_err.to_string();
        assert!(
            msg.contains("Desktop host 'macbook-pro' is offline; host tools are paused."),
            "unexpected offline error: {msg}"
        );

        // Register a desktop host session.
        let (sid, mut rx) = bridge.register_session(
            ws,
            user,
            "dev-1".to_string(),
            "Liam's MacBook".to_string(),
            "macos".to_string(),
        );
        match rx.recv().await.unwrap() {
            DesktopServerFrame::Welcome { session_id } => assert_eq!(session_id, sid),
            other => panic!("expected Welcome, got {other:?}"),
        }

        // Handle Hello with plugin state.
        let cid = Uuid::now_v7();
        bridge.handle_client_frame(
            sid,
            DesktopClientFrame::Hello {
                device_id: "dev-1".to_string(),
                host_name: "Liam's MacBook".to_string(),
                platform: "macos".to_string(),
                worktree_paths: HashMap::from([(
                    "repo".to_string(),
                    "/Users/liam/repo".to_string(),
                )]),
                plugin_states: vec![DesktopPluginState {
                    connector_id: cid.to_string(),
                    slug: "xcode".to_string(),
                    state: "running".to_string(),
                    pid: Some(4242),
                    started_at: Some(Utc::now()),
                    last_error: String::new(),
                }],
            },
        );

        assert_eq!(bridge.list_hosts(ws, user).len(), 1);
        assert!(bridge.is_host_online(ws, user, "dev-1").is_some());
        let (host, pstate) = bridge.plugin_state(ws, user, cid).unwrap();
        assert_eq!(host.host_name, "Liam's MacBook");
        assert_eq!(pstate.pid, Some(4242));

        // Spawn simulated desktop responder.
        let bridge_bg = Arc::clone(&bridge);
        let responder = tokio::spawn(async move {
            if let Some(DesktopServerFrame::RpcRequest {
                request_id,
                method,
                payload,
            }) = rx.recv().await
            {
                assert_eq!(method, "plugin.call_tool");
                assert_eq!(payload["tool"], "build");
                bridge_bg.handle_client_frame(
                    sid,
                    DesktopClientFrame::RpcResponse {
                        request_id,
                        ok: true,
                        result: Some(json!({
                            "content": [{"type": "text", "text": "built ok"}],
                            "isError": false
                        })),
                        error: None,
                    },
                );
            }
        });

        let (call_res, host_used) = bridge
            .call_tool(
                ws,
                user,
                Some("dev-1"),
                cid,
                "xcode",
                "local_binary",
                &LaunchSpec::default(),
                None,
                "build",
                json!({"scheme": "App"}),
            )
            .await
            .unwrap();
        responder.await.unwrap();
        assert!(!call_res.is_error);
        assert_eq!(call_res.content[0]["text"], "built ok");
        assert_eq!(host_used.device_id, "dev-1");

        // Unregistering marks host offline again.
        bridge.unregister_session(sid);
        assert!(bridge.list_hosts(ws, user).is_empty());
        assert!(bridge.is_host_online(ws, user, "").is_none());
    }
}
