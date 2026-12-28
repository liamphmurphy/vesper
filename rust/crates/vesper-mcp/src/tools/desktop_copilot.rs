//! Desktop VM Co-Pilot MCP tools: `desktop_observe`, `desktop_screenshot`,
//! and `desktop_act`.
//!
//! Strictly obeys the desktop's explicit 3-state control pill:
//! - `you`: private solo control — refuses both observation and input injection.
//! - `watch`: read-only observation (`desktop_observe` / `desktop_screenshot`),
//!   refuses `desktop_act`.
//! - `co_pilot`: shared drive (`desktop_act` + observation), snapping back to
//!   `you` immediately when the human triggers Take Over.

use std::io::Cursor;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_runner::engine::desktop_vm::{
    DesktopAction, DesktopControlMode, DesktopVmBackend, DesktopVmState,
};

use crate::error::McpError;
use crate::{ToolContext, ToolDef, ToolRegistry};

const ARTIFACT_BUCKET: &str = "artifacts";

pub fn register(reg: &mut ToolRegistry) {
    reg.register(ToolDef::new(
        "desktop_observe",
        "Observe a running Vesper Desktop VM live: captures a fresh PNG frame and returns VM state, dimensions, OS, and control mode. Strictly obeys the You | Watch | Co-Pilot privacy pill — fails if the desktop is in private 'you' mode.",
        json!({
            "type": "object",
            "properties": {
                "desktop_id": {
                    "type": "string",
                    "description": "ID of the desktop VM to observe (optional if exactly one running desktop is in watch or co_pilot mode)"
                },
                "include_image": {
                    "type": "boolean",
                    "description": "Include base64-encoded PNG data in the response alongside artifact storage (default true)"
                }
            },
            "additionalProperties": false
        }),
        true,
        desktop_observe_tool,
    ));

    reg.register(ToolDef::new(
        "desktop_screenshot",
        "Capture a fresh PNG screenshot of a running Vesper Desktop VM (requires 'watch' or 'co_pilot' mode; refuses private 'you' mode).",
        json!({
            "type": "object",
            "properties": {
                "desktop_id": {
                    "type": "string",
                    "description": "ID of the desktop VM to screenshot (optional if exactly one running desktop is in watch or co_pilot mode)"
                }
            },
            "additionalProperties": false
        }),
        true,
        desktop_screenshot_tool,
    ));

    reg.register(ToolDef::new(
        "desktop_act",
        "Inject one pointer or keyboard action into a running Vesper Desktop VM (click, double_click, right_click, move, drag, scroll, type, key, hotkey, or wait). Strictly requires 'co_pilot' mode — refuses 'you' and 'watch' modes and aborts immediately if the human triggers Take Over.",
        json!({
            "type": "object",
            "properties": {
                "desktop_id": {
                    "type": "string",
                    "description": "ID of the desktop VM (optional if exactly one running desktop is in co_pilot mode)"
                },
                "action": {
                    "type": "string",
                    "enum": ["move", "click", "double_click", "right_click", "drag", "scroll", "type", "key", "hotkey", "wait"],
                    "description": "Input action to execute"
                },
                "x": { "type": "integer", "minimum": 0, "description": "Target X pixel coordinate" },
                "y": { "type": "integer", "minimum": 0, "description": "Target Y pixel coordinate" },
                "to_x": { "type": "integer", "minimum": 0, "description": "Drag destination X pixel coordinate" },
                "to_y": { "type": "integer", "minimum": 0, "description": "Drag destination Y pixel coordinate" },
                "delta_x": { "type": "integer", "description": "Horizontal scroll delta in 1/120 wheel units" },
                "delta_y": { "type": "integer", "description": "Vertical scroll delta in 1/120 wheel units" },
                "text": { "type": "string", "description": "Printable ASCII text to type (for action=type)" },
                "key": { "type": "string", "description": "Key name such as Return, Escape, Tab, BackSpace, Up (for action=key)" },
                "keys": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Key combo such as [\"ctrl\", \"l\"] (for action=hotkey)"
                },
                "wait_ms": { "type": "integer", "minimum": 50, "maximum": 10000, "description": "Wait duration in milliseconds (for action=wait)" },
                "observe_after": { "type": "boolean", "description": "Capture a fresh PNG frame after the action (default false)" },
                "reason": { "type": "string", "description": "Concise plain-English explanation of why you are performing this action" }
            },
            "required": ["action", "reason"],
            "additionalProperties": false
        }),
        false,
        desktop_act_tool,
    ));
}

#[derive(Debug, Default, Deserialize)]
struct ObserveArgs {
    #[serde(default)]
    desktop_id: Option<String>,
    #[serde(default = "default_true")]
    include_image: bool,
}

#[derive(Debug, Default, Deserialize)]
struct ScreenshotArgs {
    #[serde(default)]
    desktop_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ActArgs {
    #[serde(default)]
    desktop_id: Option<String>,
    action: String,
    #[serde(default)]
    x: Option<u32>,
    #[serde(default)]
    y: Option<u32>,
    #[serde(default)]
    to_x: Option<u32>,
    #[serde(default)]
    to_y: Option<u32>,
    #[serde(default)]
    delta_x: Option<i32>,
    #[serde(default)]
    delta_y: Option<i32>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    keys: Option<Vec<String>>,
    #[serde(default)]
    wait_ms: Option<u64>,
    #[serde(default)]
    observe_after: bool,
    reason: String,
}

fn default_true() -> bool {
    true
}

async fn require_desktop_backend(ctx: &ToolContext) -> Result<Arc<dyn DesktopVmBackend>, McpError> {
    let slot = ctx.deps.desktop_vm.as_ref().ok_or_else(|| {
        McpError::Internal("desktop microVM backend is not configured on this server".into())
    })?;
    slot.read().await.clone().ok_or_else(|| {
        McpError::Internal(
            "desktop microVM backend is not active (requires the local microVM runner)".into(),
        )
    })
}

async fn resolve_desktop_id(
    backend: &dyn DesktopVmBackend,
    explicit: Option<&str>,
    require_copilot: bool,
) -> Result<String, McpError> {
    if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(id.to_owned());
    }
    let desktops = backend.list_desktops().await;
    let eligible: Vec<_> = desktops
        .iter()
        .filter(|d| {
            d.state == DesktopVmState::Running
                && if require_copilot {
                    d.control_mode == DesktopControlMode::CoPilot
                } else {
                    matches!(
                        d.control_mode,
                        DesktopControlMode::Watch | DesktopControlMode::CoPilot
                    )
                }
        })
        .collect();
    match eligible.as_slice() {
        [only] => Ok(only.id.clone()),
        [] => Err(McpError::invalid(if require_copilot {
            "no running desktop VM is currently in 'co_pilot' mode; ask the person to switch the control pill to Co-Pilot or pass desktop_id"
        } else {
            "no running desktop VM is currently in 'watch' or 'co_pilot' mode; ask the person to switch the control pill from You or pass desktop_id"
        })),
        many => {
            let ids: Vec<&str> = many.iter().map(|d| d.id.as_str()).collect();
            Err(McpError::invalid(format!(
                "multiple eligible desktops are running ({}); specify desktop_id",
                ids.join(", ")
            )))
        }
    }
}

async fn maybe_store_png(ctx: &ToolContext, desktop_id: &str, png: &[u8]) -> Option<String> {
    let blobs = ctx.deps.blobs.as_ref()?;
    let key = format!("desktop-frames/{desktop_id}/{}.png", Uuid::now_v7());
    let size = u64::try_from(png.len()).ok()?;
    blobs
        .put(ARTIFACT_BUCKET, &key, Cursor::new(png), size, "image/png")
        .await
        .ok()?;
    Some(key)
}

async fn desktop_observe_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let args: ObserveArgs = serde_json::from_value(args)
        .map_err(|e| McpError::invalid(format!("invalid desktop_observe args: {e}")))?;
    let backend = require_desktop_backend(&ctx).await?;
    let id = resolve_desktop_id(backend.as_ref(), args.desktop_id.as_deref(), false).await?;
    let (info, frame) = backend
        .observe_desktop(&id)
        .await
        .map_err(map_desktop_tool_err)?;
    let blob_key = maybe_store_png(&ctx, &id, &frame.png_bytes).await;
    let mut out = json!({
        "desktop_id": info.id,
        "name": info.name,
        "os": info.os,
        "transport": info.transport,
        "state": info.state,
        "control_mode": info.control_mode,
        "width": frame.width,
        "height": frame.height,
        "scale_x100": frame.scale_x100,
        "png_size_bytes": frame.png_bytes.len(),
        "blob_key": blob_key,
    });
    if args.include_image
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("mime_type".into(), json!("image/png"));
        obj.insert(
            "image_base64".into(),
            json!(BASE64.encode(&frame.png_bytes)),
        );
    }
    Ok(out)
}

async fn desktop_screenshot_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let args: ScreenshotArgs = serde_json::from_value(args)
        .map_err(|e| McpError::invalid(format!("invalid desktop_screenshot args: {e}")))?;
    let backend = require_desktop_backend(&ctx).await?;
    let id = resolve_desktop_id(backend.as_ref(), args.desktop_id.as_deref(), false).await?;
    let (info, frame) = backend
        .observe_desktop(&id)
        .await
        .map_err(map_desktop_tool_err)?;
    let blob_key = maybe_store_png(&ctx, &id, &frame.png_bytes).await;
    Ok(json!({
        "desktop_id": info.id,
        "name": info.name,
        "control_mode": info.control_mode,
        "width": frame.width,
        "height": frame.height,
        "scale_x100": frame.scale_x100,
        "mime_type": "image/png",
        "png_size_bytes": frame.png_bytes.len(),
        "blob_key": blob_key,
        "image_base64": BASE64.encode(&frame.png_bytes),
    }))
}

fn parse_action(args: &ActArgs) -> Result<DesktopAction, McpError> {
    if args.reason.trim().is_empty() {
        return Err(McpError::invalid("reason is required for desktop_act"));
    }
    let req_xy = |x: Option<u32>, y: Option<u32>, name: &str| -> Result<(u32, u32), McpError> {
        match (x, y) {
            (Some(x), Some(y)) => Ok((x, y)),
            _ => Err(McpError::invalid(format!("{name} requires x and y"))),
        }
    };
    match args.action.as_str() {
        "move" => {
            let (x, y) = req_xy(args.x, args.y, "move")?;
            Ok(DesktopAction::Move { x, y })
        }
        "click" => {
            let (x, y) = req_xy(args.x, args.y, "click")?;
            Ok(DesktopAction::Click { x, y })
        }
        "double_click" => {
            let (x, y) = req_xy(args.x, args.y, "double_click")?;
            Ok(DesktopAction::DoubleClick { x, y })
        }
        "right_click" => {
            let (x, y) = req_xy(args.x, args.y, "right_click")?;
            Ok(DesktopAction::RightClick { x, y })
        }
        "drag" => {
            let (x, y) = req_xy(args.x, args.y, "drag")?;
            let (to_x, to_y) = req_xy(args.to_x, args.to_y, "drag destination")?;
            Ok(DesktopAction::Drag { x, y, to_x, to_y })
        }
        "scroll" => {
            let (x, y) = req_xy(args.x, args.y, "scroll")?;
            Ok(DesktopAction::Scroll {
                x,
                y,
                delta_x: args.delta_x.unwrap_or(0),
                delta_y: args.delta_y.unwrap_or(0),
            })
        }
        "type" => {
            let text = args
                .text
                .clone()
                .filter(|t| !t.is_empty())
                .ok_or_else(|| McpError::invalid("type requires non-empty text"))?;
            Ok(DesktopAction::Type { text })
        }
        "key" => {
            let key = args
                .key
                .clone()
                .filter(|k| !k.trim().is_empty())
                .ok_or_else(|| McpError::invalid("key requires key name"))?;
            Ok(DesktopAction::Key { key })
        }
        "hotkey" => {
            let keys = args
                .keys
                .clone()
                .filter(|k| !k.is_empty())
                .ok_or_else(|| McpError::invalid("hotkey requires non-empty keys list"))?;
            Ok(DesktopAction::Hotkey { keys })
        }
        "wait" => Ok(DesktopAction::Wait {
            ms: args.wait_ms.unwrap_or(500),
        }),
        other => Err(McpError::invalid(format!(
            "unsupported desktop_act action: {other}"
        ))),
    }
}

async fn desktop_act_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let args: ActArgs = serde_json::from_value(args)
        .map_err(|e| McpError::invalid(format!("invalid desktop_act args: {e}")))?;
    let action = parse_action(&args)?;
    let backend = require_desktop_backend(&ctx).await?;
    let id = resolve_desktop_id(backend.as_ref(), args.desktop_id.as_deref(), true).await?;
    let info = backend
        .inject_action(&id, action)
        .await
        .map_err(map_desktop_tool_err)?;
    let mut out = json!({
        "ok": true,
        "desktop_id": info.id,
        "action": args.action,
        "reason": args.reason,
        "control_mode": info.control_mode,
    });
    if args.observe_after
        && let Ok((_, frame)) = backend.observe_desktop(&id).await
    {
        let blob_key = maybe_store_png(&ctx, &id, &frame.png_bytes).await;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("width".into(), json!(frame.width));
            obj.insert("height".into(), json!(frame.height));
            obj.insert("blob_key".into(), json!(blob_key));
            obj.insert(
                "image_base64".into(),
                json!(BASE64.encode(&frame.png_bytes)),
            );
        }
    }
    Ok(out)
}

fn map_desktop_tool_err(err: String) -> McpError {
    if err.contains("not found") {
        McpError::NotFound(err)
    } else if err.contains("mode") || err.contains("unsupported") || err.contains("aborted") {
        McpError::invalid(err)
    } else {
        McpError::Internal(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use chrono::Utc;
    use sqlx::postgres::PgPoolOptions;
    use std::time::Duration;
    use tokio::sync::Mutex;
    use vesper_guest_proto::display::{
        CAP_RAW_BGRA, DISPLAY_PROTO_VERSION, DisplayClientMsg, DisplayServerMsg, FrameTiles,
        PixelFormat, Tile, TileEncoding, read_client_msg, write_server_msg,
    };
    use vesper_realtime::hub::Hub;
    use vesper_runner::agents::store::Agent;
    use vesper_runner::agents::tokens::Caller;
    use vesper_runner::engine::desktop_vm::{
        CreateDesktopSpec, DesktopCapabilities, DesktopDevOverlayReq, DesktopMode,
        DesktopOpenBranchReq, DesktopOs, DesktopScriptResult, DesktopSnapshotInfo,
        DesktopTransportKind, DesktopVmInfo,
    };
    use vesper_runner::engine::sandbox_shared::DevPty;
    use vesper_runner::microvm::driver::{BoxFuture, ByteStream};
    use vesper_runner::runs::Service as RunsService;

    use crate::Deps;

    struct FakeDesktopBackend {
        vm: Mutex<DesktopVmInfo>,
        received_inputs: Arc<Mutex<Vec<DisplayClientMsg>>>,
    }

    impl FakeDesktopBackend {
        fn new(mode: DesktopControlMode) -> Self {
            Self {
                vm: Mutex::new(DesktopVmInfo {
                    id: "dt-copilot".into(),
                    name: "dev-linux".into(),
                    os: DesktopOs::Linux,
                    transport: DesktopTransportKind::Vsock,
                    state: DesktopVmState::Running,
                    control_mode: mode,
                    default_mode: DesktopMode::Desktop,
                    desktop_active: true,
                    width: 4,
                    height: 4,
                    scale_x100: 100,
                    cpus: 2,
                    memory_mb: 2048,
                    nix_packages: Vec::new(),
                    host_shares: Vec::new(),
                    auth_profile_ids: Vec::new(),
                    mirror_host_auth: false,
                    chat_id: None,
                    space_id: None,
                    overlay_bytes: 0,
                    created_at: Utc::now(),
                    error: None,
                    snapshots: Vec::new(),
                }),
                received_inputs: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl DesktopVmBackend for FakeDesktopBackend {
        fn capabilities(&self) -> DesktopCapabilities {
            DesktopCapabilities {
                available: true,
                has_desktop_image: true,
                supported_os: vec![DesktopOs::Linux],
                planned_os: Vec::new(),
                note: None,
            }
        }
        fn list_desktops(&self) -> BoxFuture<'_, Vec<DesktopVmInfo>> {
            Box::pin(async move { vec![self.vm.lock().await.clone()] })
        }
        fn get_desktop(&self, id: &str) -> BoxFuture<'_, Option<DesktopVmInfo>> {
            let id = id.to_owned();
            Box::pin(async move {
                let v = self.vm.lock().await.clone();
                (v.id == id).then_some(v)
            })
        }
        fn create_desktop(
            &self,
            _spec: CreateDesktopSpec,
        ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn start_desktop(&self, _id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn stop_desktop(&self, _id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn delete_desktop(&self, _id: &str) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn set_control_mode(
            &self,
            _id: &str,
            mode: DesktopControlMode,
        ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            Box::pin(async move {
                let mut g = self.vm.lock().await;
                g.control_mode = mode;
                Ok(g.clone())
            })
        }
        fn create_snapshot(
            &self,
            _id: &str,
            _name: String,
        ) -> BoxFuture<'_, Result<DesktopSnapshotInfo, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn restore_snapshot(
            &self,
            _id: &str,
            _snapshot_id: &str,
        ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn ensure_desktop_session(
            &self,
            _id: &str,
        ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            Box::pin(async move { Ok(self.vm.lock().await.clone()) })
        }
        fn open_pty(
            &self,
            _id: &str,
            _cols: u16,
            _rows: u16,
        ) -> BoxFuture<'_, Result<Box<dyn DevPty>, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn sync_dev_overlay(
            &self,
            _id: &str,
            _req: DesktopDevOverlayReq,
        ) -> BoxFuture<'_, Result<DesktopScriptResult, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn open_branch(
            &self,
            _id: &str,
            _req: DesktopOpenBranchReq,
        ) -> BoxFuture<'_, Result<DesktopScriptResult, String>> {
            Box::pin(async { Err("unused".into()) })
        }
        fn open_display_stream(
            &self,
            _id: &str,
        ) -> BoxFuture<'_, Result<Box<dyn ByteStream>, String>> {
            let log = Arc::clone(&self.received_inputs);
            Box::pin(async move {
                let (client_end, mut server_end) = tokio::io::duplex(64 * 1024);
                tokio::spawn(async move {
                    let _hello = read_client_msg(&mut server_end).await;
                    let _ = write_server_msg(
                        &mut server_end,
                        &DisplayServerMsg::ServerHello {
                            proto_version: DISPLAY_PROTO_VERSION,
                            width: 4,
                            height: 4,
                            scale_x100: 100,
                            pixel_format: PixelFormat::Bgra8888,
                            capabilities: CAP_RAW_BGRA,
                        },
                    )
                    .await;
                    while let Ok(msg) = read_client_msg(&mut server_end).await {
                        if matches!(msg, DisplayClientMsg::RequestKeyframe) {
                            let pixels = vec![0x33u8; 4 * 4 * 4];
                            let _ = write_server_msg(
                                &mut server_end,
                                &DisplayServerMsg::FrameTiles(FrameTiles {
                                    seq: 1,
                                    timestamp_us: 10,
                                    width: 4,
                                    height: 4,
                                    scale_x100: 100,
                                    tiles: vec![Tile {
                                        x: 0,
                                        y: 0,
                                        width: 4,
                                        height: 4,
                                        stride: 16,
                                        encoding: TileEncoding::RawBgra,
                                        data: Bytes::from(pixels),
                                    }],
                                }),
                            )
                            .await;
                        } else {
                            log.lock().await.push(msg);
                        }
                    }
                });
                Ok(Box::new(client_end) as Box<dyn ByteStream>)
            })
        }
    }

    fn test_ctx(backend: Arc<dyn DesktopVmBackend>) -> ToolContext {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
            .unwrap();
        let runs = Arc::new(RunsService::new(pool.clone()));
        let slot = Arc::new(tokio::sync::RwLock::new(Some(backend)));
        let deps = Deps::new(pool, runs, Hub::new()).with_desktop_vm(slot);
        let now = Utc::now();
        ToolContext {
            deps,
            caller: Caller {
                agent: Agent {
                    id: Uuid::now_v7(),
                    workspace_id: Uuid::now_v7(),
                    name: "Judy".into(),
                    handle: "judy".into(),
                    color_index: 0,
                    role: "engineer".into(),
                    specialty: String::new(),
                    model: String::new(),
                    status: "active".into(),
                    max_concurrency: 1,
                    created_at: now,
                    updated_at: now,
                    current_definition_version_id: None,
                    kind: "persona".into(),
                    archived_at: None,
                },
                token_id: Uuid::now_v7(),
                kind: "run".into(),
                run_id: Some(Uuid::now_v7()),
            },
            tool_name: "desktop_observe".into(),
        }
    }

    #[tokio::test]
    async fn control_modes_enforce_you_watch_and_copilot_boundaries() {
        // 1. Private `you` mode rejects both observe and act.
        let fake = Arc::new(FakeDesktopBackend::new(DesktopControlMode::You));
        let ctx = test_ctx(fake.clone());
        let err = desktop_observe_tool(ctx.clone(), json!({"desktop_id": "dt-copilot"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("you"), "unexpected err: {err}");
        let err = desktop_act_tool(
            ctx.clone(),
            json!({"desktop_id": "dt-copilot", "action": "click", "x": 1, "y": 1, "reason": "test"}),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("you"), "unexpected err: {err}");

        // 2. `watch` mode allows observe & screenshot, but rejects act.
        fake.set_control_mode("dt-copilot", DesktopControlMode::Watch)
            .await
            .unwrap();
        let obs = desktop_observe_tool(ctx.clone(), json!({}))
            .await
            .expect("watch observe");
        assert_eq!(obs["desktop_id"], "dt-copilot");
        assert_eq!(obs["width"], 4);
        let decoded = BASE64
            .decode(obs["image_base64"].as_str().unwrap())
            .unwrap();
        assert!(decoded.starts_with(b"\x89PNG\r\n\x1a\n"));

        let act_err = desktop_act_tool(
            ctx.clone(),
            json!({"desktop_id": "dt-copilot", "action": "click", "x": 2, "y": 2, "reason": "test"}),
        )
        .await
        .unwrap_err();
        assert!(act_err.to_string().contains("watch"), "err: {act_err}");

        // 3. `co_pilot` mode allows act + post-action observation and delivers real PORT_DISPLAY events.
        fake.set_control_mode("dt-copilot", DesktopControlMode::CoPilot)
            .await
            .unwrap();
        let acted = desktop_act_tool(
            ctx.clone(),
            json!({
                "action": "click",
                "x": 2,
                "y": 3,
                "observe_after": true,
                "reason": "click target button"
            }),
        )
        .await
        .expect("co_pilot click");
        assert_eq!(acted["ok"], true);
        assert!(acted["image_base64"].as_str().is_some());
        tokio::time::sleep(Duration::from_millis(20)).await;
        let log = fake.received_inputs.lock().await;
        assert!(
            log.iter()
                .any(|m| matches!(m, DisplayClientMsg::PointerMove { x: 2, y: 3, .. })),
            "expected PointerMove, got {log:?}"
        );
        assert!(
            log.iter()
                .any(|m| matches!(m, DisplayClientMsg::PointerButton { pressed: true, .. })),
            "expected PointerButton down, got {log:?}"
        );
    }
}
