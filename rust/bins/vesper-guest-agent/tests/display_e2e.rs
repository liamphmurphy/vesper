//! End-to-end tests for the guest display stack:
//! 1. `start_desktop` / `stop_desktop` RPCs + full `PORT_DISPLAY` binary
//!    session (handshake, damage tiles, resize, pointer/key/scroll, clipboard, ping/pong).
//! 2. Pure-Rust `WaylandBackend` wired against an in-process mock wlroots
//!    compositor speaking real Wayland wire messages + `SCM_RIGHTS` memfd buffers.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{self, Seek, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use tokio::io::DuplexStream;
use tokio_util::sync::CancellationToken;
use vesper_guest_agent::agent::AgentServer;
use vesper_guest_agent::display::DesktopManager;
use vesper_guest_agent::display::wayland::{
    CapturedFrame, DisplayBackend, DisplayGeometry, WaylandBackend,
};
use vesper_guest_agent::display::wl_wire::{WlBuilder, WlConn, WlReader};
use vesper_guest_proto::display::{
    CAP_AUDIO_OPUS, CAP_CLIPBOARD, CAP_JPEG, CAP_RAW_BGRA, CAP_RESIZE, CAP_WEBP, CAP_ZLIB_BGRA,
    DISPLAY_PROTO_VERSION, DisplayClientMsg, DisplayServerMsg, PixelFormat, ScrollAxis, Tile,
    TileEncoding, read_server_msg, write_client_msg,
};
use vesper_guest_proto::{Client, Dial, PORT_DISPLAY, StartDesktopReq};

#[derive(Debug, Default)]
struct RecordedInputs {
    resizes: Vec<(u32, u32, u16)>,
    moves: Vec<(u32, u32, u32, u32)>,
    buttons: Vec<(u32, bool)>,
    scrolls: Vec<(ScrollAxis, i32)>,
    keys: Vec<(u32, bool)>,
    modifiers: Vec<(u32, u32, u32, u32)>,
    host_clipboard: Vec<(String, Bytes)>,
    guest_clipboard_queue: Vec<(String, Bytes)>,
}

struct FakeBackend {
    geom: DisplayGeometry,
    recorded: Arc<Mutex<RecordedInputs>>,
    sent_initial: bool,
}

impl DisplayBackend for FakeBackend {
    fn geometry(&self) -> DisplayGeometry {
        self.geom
    }

    fn capabilities(&self) -> u32 {
        CAP_RAW_BGRA | CAP_RESIZE | CAP_CLIPBOARD
    }

    fn capture_frame(&mut self, full_keyframe: bool) -> Result<Option<CapturedFrame>, String> {
        if !full_keyframe && self.sent_initial {
            return Ok(None);
        }
        self.sent_initial = true;
        let tile = Tile {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            stride: 8,
            encoding: TileEncoding::RawBgra,
            data: Bytes::from(vec![
                0x11, 0x22, 0x33, 0xFF, 0x44, 0x55, 0x66, 0xFF, 0, 0, 0, 0xFF, 1, 2, 3, 0xFF,
            ]),
        };
        Ok(Some(CapturedFrame {
            timestamp_us: 123_456,
            width: self.geom.width,
            height: self.geom.height,
            scale_x100: self.geom.scale_x100,
            tiles: vec![tile],
        }))
    }

    fn resize(
        &mut self,
        width: u32,
        height: u32,
        scale_x100: u16,
    ) -> Result<DisplayGeometry, String> {
        self.geom = DisplayGeometry {
            width,
            height,
            scale_x100,
        };
        self.recorded
            .lock()
            .unwrap()
            .resizes
            .push((width, height, scale_x100));
        self.sent_initial = false;
        Ok(self.geom)
    }

    fn pointer_move(&mut self, x: u32, y: u32, extent_w: u32, extent_h: u32) -> Result<(), String> {
        self.recorded
            .lock()
            .unwrap()
            .moves
            .push((x, y, extent_w, extent_h));
        Ok(())
    }

    fn pointer_button(&mut self, button: u32, pressed: bool) -> Result<(), String> {
        self.recorded
            .lock()
            .unwrap()
            .buttons
            .push((button, pressed));
        Ok(())
    }

    fn pointer_scroll(&mut self, axis: ScrollAxis, delta_120: i32) -> Result<(), String> {
        self.recorded
            .lock()
            .unwrap()
            .scrolls
            .push((axis, delta_120));
        Ok(())
    }

    fn key_event(&mut self, evdev_keycode: u32, pressed: bool) -> Result<(), String> {
        self.recorded
            .lock()
            .unwrap()
            .keys
            .push((evdev_keycode, pressed));
        Ok(())
    }

    fn modifiers(
        &mut self,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    ) -> Result<(), String> {
        self.recorded
            .lock()
            .unwrap()
            .modifiers
            .push((depressed, latched, locked, group));
        Ok(())
    }

    fn set_clipboard(&mut self, mime_type: String, data: Bytes) -> Result<(), String> {
        self.recorded
            .lock()
            .unwrap()
            .host_clipboard
            .push((mime_type, data));
        Ok(())
    }

    fn poll_clipboard(&mut self) -> Result<Option<(String, Bytes)>, String> {
        Ok(self.recorded.lock().unwrap().guest_clipboard_queue.pop())
    }
}

fn rpc_client(srv: Arc<AgentServer>) -> Client<impl Dial<Conn = DuplexStream>> {
    Client::new(move || {
        let srv = Arc::clone(&srv);
        async move {
            let (host, guest) = tokio::io::duplex(256 << 10);
            tokio::spawn(async move { srv.handle_conn(guest).await });
            Ok::<_, io::Error>(host)
        }
    })
}

#[tokio::test]
async fn start_desktop_rpc_and_display_session_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let recorded = Arc::new(Mutex::new(RecordedInputs {
        guest_clipboard_queue: vec![(
            "text/plain;charset=utf-8".into(),
            Bytes::from_static(b"copied-in-linux"),
        )],
        ..Default::default()
    }));
    let rec_factory = Arc::clone(&recorded);
    let mgr = Arc::new(DesktopManager::with_backend_factory(
        dir.path().to_path_buf(),
        Arc::new(move |info| {
            Ok(Box::new(FakeBackend {
                geom: info.geometry,
                recorded: Arc::clone(&rec_factory),
                sent_initial: false,
            }))
        }),
    ));

    let cancel = CancellationToken::new();
    let srv = Arc::new(AgentServer::new(cancel.clone()).with_desktop_manager(Arc::clone(&mgr)));
    let rpc = rpc_client(Arc::clone(&srv));

    // Start desktop via PORT_RPC.
    let started = rpc
        .start_desktop(&StartDesktopReq {
            width: 1280,
            height: 800,
            scale_x100: 200,
            session_cmd: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(started.port, PORT_DISPLAY);
    assert_eq!(
        (started.width, started.height, started.scale_x100),
        (1280, 800, 200)
    );

    // Bind a Unix socket acting as PORT_DISPLAY.
    let disp_sock = dir.path().join("display.sock");
    let mut ln = tokio::net::UnixListener::bind(&disp_sock).unwrap();
    let ln_mgr = Arc::clone(&mgr);
    let ln_cancel = cancel.clone();
    let ln_task = tokio::spawn(async move { ln_mgr.serve_listener(&mut ln, ln_cancel).await });

    let mut conn = tokio::net::UnixStream::connect(&disp_sock).await.unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::ClientHello {
            proto_version: DISPLAY_PROTO_VERSION,
            width: 1440,
            height: 900,
            scale_x100: 200,
            preferred_encoding: TileEncoding::RawBgra,
            capabilities: CAP_RAW_BGRA | CAP_RESIZE | CAP_CLIPBOARD,
        },
    )
    .await
    .unwrap();

    // Expect ServerHello with negotiated geometry.
    let hello = read_server_msg(&mut conn).await.unwrap();
    assert_eq!(
        hello,
        DisplayServerMsg::ServerHello {
            proto_version: DISPLAY_PROTO_VERSION,
            width: 1440,
            height: 900,
            scale_x100: 200,
            pixel_format: PixelFormat::Bgra8888,
            capabilities: CAP_RAW_BGRA
                | CAP_ZLIB_BGRA
                | CAP_JPEG
                | CAP_WEBP
                | CAP_RESIZE
                | CAP_CLIPBOARD
                | CAP_AUDIO_OPUS,
        }
    );

    // Send input events + clipboard + ping.
    write_client_msg(&mut conn, &DisplayClientMsg::Ping { nonce: 99 })
        .await
        .unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::PointerMove {
            x: 300,
            y: 200,
            extent_w: 1440,
            extent_h: 900,
        },
    )
    .await
    .unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::PointerButton {
            button: 0x110,
            pressed: true,
        },
    )
    .await
    .unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::PointerScroll {
            axis: ScrollAxis::Vertical,
            delta_120: -120,
        },
    )
    .await
    .unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::KeyEvent {
            evdev_keycode: 30,
            pressed: true,
        },
    )
    .await
    .unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::Modifiers {
            depressed: 1,
            latched: 0,
            locked: 0,
            group: 0,
        },
    )
    .await
    .unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::ClipboardSet {
            mime_type: "text/plain;charset=utf-8".into(),
            data: Bytes::from_static(b"from-macos"),
        },
    )
    .await
    .unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::Resize {
            width: 1920,
            height: 1080,
            scale_x100: 200,
        },
    )
    .await
    .unwrap();

    // Collect Pong, ClipboardData, and resized FrameTiles.
    let mut got_pong = false;
    let mut got_clip = false;
    let mut got_resized_frame = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !(got_pong && got_clip && got_resized_frame) {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(rem, read_server_msg(&mut conn))
            .await
            .unwrap()
            .unwrap();
        match msg {
            DisplayServerMsg::Pong { nonce: 99, .. } => got_pong = true,
            DisplayServerMsg::ClipboardData { mime_type, data } => {
                assert_eq!(mime_type, "text/plain;charset=utf-8");
                assert_eq!(data.as_ref(), b"copied-in-linux");
                got_clip = true;
            }
            DisplayServerMsg::FrameTiles(ft) => {
                assert!(!ft.tiles.is_empty());
                if (ft.width, ft.height) == (1920, 1080) {
                    got_resized_frame = true;
                }
            }
            _ => {}
        }
    }

    {
        let rec = recorded.lock().unwrap();
        assert_eq!(rec.moves, vec![(300, 200, 1440, 900)]);
        assert_eq!(rec.buttons, vec![(0x110, true)]);
        assert_eq!(rec.scrolls, vec![(ScrollAxis::Vertical, -120)]);
        assert_eq!(rec.keys, vec![(30, true)]);
        assert_eq!(rec.modifiers, vec![(1, 0, 0, 0)]);
        assert_eq!(
            rec.host_clipboard,
            vec![(
                "text/plain;charset=utf-8".into(),
                Bytes::from_static(b"from-macos")
            )]
        );
        assert!(rec.resizes.contains(&(1920, 1080, 200)));
    }

    drop(conn);
    rpc.stop_desktop().await.unwrap();
    cancel.cancel();
    let _ = ln_task.await;
}

/// Exercises the pure-Rust `WaylandBackend` against a real in-process mock
/// wlroots compositor over `UnixStream::pair()` with real `SCM_RIGHTS` SHM FDs.
#[test]
fn wayland_backend_speaks_wlroots_wire_protocol_with_shm_capture_and_input() {
    let (client_sock, server_sock) = UnixStream::pair().unwrap();

    #[derive(Default)]
    struct MockLog {
        custom_mode: Option<(i32, i32, i32)>,
        scale_fixed: Option<i32>,
        pointer_moves: Vec<(u32, u32, u32, u32)>,
        key_events: Vec<(u32, u32)>,
        keymap_bytes: usize,
    }
    let log = Arc::new(Mutex::new(MockLog::default()));
    let srv_log = Arc::clone(&log);

    // Spawn mock wlroots compositor speaking binary Wayland wire protocol.
    let server_thread = std::thread::spawn(move || {
        let mut srv = WlConn::from_stream(server_sock).unwrap();
        let mut registry_id = 0u32;
        let mut shm_id = 0u32;
        let mut screencopy_mgr_id = 0u32;
        let mut output_mgr_id = 0u32;
        let mut vptr_mgr_id = 0u32;
        let mut vkbd_mgr_id = 0u32;
        let mut vptr_id = 0u32;
        let mut vkbd_id = 0u32;
        let mut shm_file: Option<std::fs::File> = None;
        let mut cfg_id = 0u32;
        let mut cfg_head_id = 0u32;
        let mut out_w: u32 = 4;
        let mut out_h: u32 = 4;

        while let Ok(mut msg) = srv.recv() {
            match (msg.object_id, msg.opcode) {
                // wl_display::sync(callback_id)
                (1, 0) => {
                    let mut rd = WlReader::new(&mut msg);
                    let cb = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    srv.send(&WlBuilder::new().put_u32(0).finish(cb, 0))
                        .unwrap();
                }
                // wl_display::get_registry(registry_id)
                (1, 1) => {
                    let mut rd = WlReader::new(&mut msg);
                    registry_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    let globals = [
                        (1u32, "wl_shm", 1u32),
                        (2, "wl_seat", 7),
                        (3, "wl_output", 4),
                        (4, "zwlr_screencopy_manager_v1", 3),
                        (5, "zwlr_output_manager_v1", 4),
                        (6, "zwlr_virtual_pointer_manager_v1", 2),
                        (7, "zwp_virtual_keyboard_manager_v1", 1),
                    ];
                    for (name, iface, ver) in globals {
                        srv.send(
                            &WlBuilder::new()
                                .put_u32(name)
                                .put_str(iface)
                                .put_u32(ver)
                                .finish(registry_id, 0),
                        )
                        .unwrap();
                    }
                }
                // wl_registry::bind(name, iface, version, id)
                (id, 0) if id == registry_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _name = rd.u32().unwrap();
                    let iface = rd.str().unwrap();
                    let _ver = rd.u32().unwrap();
                    let new_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    match iface.as_str() {
                        "wl_shm" => shm_id = new_id,
                        "zwlr_screencopy_manager_v1" => screencopy_mgr_id = new_id,
                        "zwlr_output_manager_v1" => {
                            output_mgr_id = new_id;
                            // Announce headless head (server-allocated id 0xFF00_0001) + done(serial=7)
                            srv.send(
                                &WlBuilder::new()
                                    .put_u32(0xFF00_0001)
                                    .finish(output_mgr_id, 0),
                            )
                            .unwrap();
                            srv.send(&WlBuilder::new().put_u32(7).finish(output_mgr_id, 1))
                                .unwrap();
                        }
                        "zwlr_virtual_pointer_manager_v1" => vptr_mgr_id = new_id,
                        "zwp_virtual_keyboard_manager_v1" => vkbd_mgr_id = new_id,
                        _ => {}
                    }
                }
                // wl_shm::create_pool(pool_id, fd, size)
                (id, 0) if id == shm_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _pool_id = rd.u32().unwrap();
                    let _size = rd.i32().unwrap();
                    let fd = rd.take_fd().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    shm_file = Some(std::fs::File::from(fd));
                }
                // zwlr_virtual_pointer_manager_v1::create_virtual_pointer(seat, id)
                (id, 0) if id == vptr_mgr_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _seat = rd.u32().unwrap();
                    vptr_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                }
                // zwp_virtual_keyboard_manager_v1::create_virtual_keyboard(seat, id)
                (id, 0) if id == vkbd_mgr_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _seat = rd.u32().unwrap();
                    vkbd_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                }
                // zwp_virtual_keyboard_v1::keymap(fmt, fd, size)
                (id, 0) if id == vkbd_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _fmt = rd.u32().unwrap();
                    let size = rd.u32().unwrap() as usize;
                    let _fd = rd.take_fd().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    srv_log.lock().unwrap().keymap_bytes = size;
                }
                // zwp_virtual_keyboard_v1::key(time, key, state)
                (id, 1) if id == vkbd_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _time = rd.u32().unwrap();
                    let key = rd.u32().unwrap();
                    let state = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    srv_log.lock().unwrap().key_events.push((key, state));
                }
                // zwlr_virtual_pointer_v1::motion_absolute(time, x, y, x_ext, y_ext)
                (id, 1) if id == vptr_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _time = rd.u32().unwrap();
                    let x = rd.u32().unwrap();
                    let y = rd.u32().unwrap();
                    let x_ext = rd.u32().unwrap();
                    let y_ext = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    srv_log
                        .lock()
                        .unwrap()
                        .pointer_moves
                        .push((x, y, x_ext, y_ext));
                }
                // zwlr_screencopy_manager_v1::capture_output(frame_id, overlay_cursor, output)
                (id, 0) if id == screencopy_mgr_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let frame_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    // Send buffer(ARGB8888=0, out_w, out_h, out_w*4) + buffer_done
                    srv.send(
                        &WlBuilder::new()
                            .put_u32(0)
                            .put_u32(out_w)
                            .put_u32(out_h)
                            .put_u32(out_w * 4)
                            .finish(frame_id, 0),
                    )
                    .unwrap();
                    srv.send(&WlBuilder::new().finish(frame_id, 6)).unwrap();
                }
                // zwlr_screencopy_frame_v1::copy (0) or copy_with_damage (2)
                (frame_id, op)
                    if (op == 0 || op == 2)
                        && frame_id != cfg_id
                        && frame_id != cfg_head_id
                        && frame_id != output_mgr_id
                        && frame_id != vptr_id
                        && frame_id != vkbd_id =>
                {
                    srv.reclaim_fds(msg.fds);
                    // Paint a recognizable BGRA pattern into the client's shared memfd!
                    if let Some(f) = shm_file.as_mut() {
                        let _ = f.seek(std::io::SeekFrom::Start(0));
                        let total = (out_w * out_h) as usize;
                        let mut pixels = Vec::with_capacity(total * 4);
                        for _ in 0..total {
                            pixels.extend_from_slice(&[0x10, 0x20, 0x30, 0xFF]);
                        }
                        let _ = f.write_all(&pixels);
                        let _ = f.flush();
                    }
                    // Emit flags(0), damage(0, 0, 2, 2), ready(0, 0, 0)
                    srv.send(&WlBuilder::new().put_u32(0).finish(frame_id, 1))
                        .unwrap();
                    srv.send(
                        &WlBuilder::new()
                            .put_u32(0)
                            .put_u32(0)
                            .put_u32(2)
                            .put_u32(2)
                            .finish(frame_id, 4),
                    )
                    .unwrap();
                    srv.send(
                        &WlBuilder::new()
                            .put_u32(0)
                            .put_u32(0)
                            .put_u32(0)
                            .finish(frame_id, 2),
                    )
                    .unwrap();
                }
                // zwlr_output_manager_v1::create_configuration(cfg_id, serial)
                (id, 0) if id == output_mgr_id => {
                    let mut rd = WlReader::new(&mut msg);
                    cfg_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                }
                // zwlr_output_configuration_v1::enable_head(head_cfg_id, head)
                (id, 0) if id == cfg_id => {
                    let mut rd = WlReader::new(&mut msg);
                    cfg_head_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                }
                // zwlr_output_configuration_head_v1::set_custom_mode(w, h, refresh)
                (id, 1) if id == cfg_head_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let w = rd.i32().unwrap();
                    let h = rd.i32().unwrap();
                    let r = rd.i32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    out_w = w as u32;
                    out_h = h as u32;
                    srv_log.lock().unwrap().custom_mode = Some((w, h, r));
                }
                // zwlr_output_configuration_head_v1::set_scale(fixed)
                (id, 4) if id == cfg_head_id => {
                    let mut rd = WlReader::new(&mut msg);
                    srv_log.lock().unwrap().scale_fixed = Some(rd.i32().unwrap());
                    srv.reclaim_fds(rd.into_remaining_fds());
                }
                // zwlr_output_configuration_v1::apply()
                (id, 2) if id == cfg_id => {
                    srv.reclaim_fds(msg.fds);
                    // succeeded (opcode 0)
                    srv.send(&WlBuilder::new().finish(cfg_id, 0)).unwrap();
                }
                _ => {
                    srv.reclaim_fds(msg.fds);
                }
            }
        }
    });

    let conn = WlConn::from_stream(client_sock).unwrap();
    let mut backend = WaylandBackend::from_conn(
        conn,
        DisplayGeometry {
            width: 4,
            height: 4,
            scale_x100: 200,
        },
    )
    .unwrap();

    // 1. Capture damaged 2x2 tile from memfd SHM painted by mock compositor.
    let frame = backend.capture_frame(false).unwrap().unwrap();
    assert_eq!((frame.width, frame.height), (4, 4));
    assert_eq!(frame.tiles.len(), 1);
    assert_eq!(
        (
            frame.tiles[0].x,
            frame.tiles[0].y,
            frame.tiles[0].width,
            frame.tiles[0].height
        ),
        (0, 0, 2, 2)
    );
    assert_eq!(&frame.tiles[0].data[0..4], &[0x10, 0x20, 0x30, 0xFF]);

    // 2. Dynamic Retina resize via zwlr_output_manager_v1.
    let resized = backend.resize(8, 6, 200).unwrap();
    assert_eq!(
        (resized.width, resized.height, resized.scale_x100),
        (8, 6, 200)
    );

    // 3. Inject virtual pointer & keyboard events.
    backend.pointer_move(4, 3, 8, 6).unwrap();
    backend.key_event(30, true).unwrap();

    // Trigger clean EOF on mock server so thread exits and releases assertions.
    drop(backend);
    server_thread.join().unwrap();

    let rec = log.lock().unwrap();
    assert!(rec.keymap_bytes > 500, "expected uploaded XKB keymap");
    assert_eq!(rec.custom_mode, Some((8, 6, 60_000)));
    assert_eq!(rec.scale_fixed, Some(512)); // 2.0 * 256
    assert_eq!(rec.pointer_moves, vec![(4, 3, 8, 6)]);
    assert_eq!(rec.key_events, vec![(30, 1)]);
}

/// Regression test for the idle `copy_with_damage` timeout & input starvation bug:
/// when the compositor has no damage yet, `capture_frame_poll` must return `Ok(None)`
/// promptly (never `Resource temporarily unavailable (os error 11)`), keep the
/// screencopy frame armed without leaking extra `capture_output` calls, allow
/// `pointer_move` and `poll_clipboard` to run immediately, and deliver the damaged
/// frame as soon as the pointer event triggers compositor damage.
#[test]
fn idle_copy_with_damage_does_not_timeout_or_starve_pointer_input() {
    let (client_sock, server_sock) = UnixStream::pair().unwrap();

    #[derive(Default)]
    struct IdleLog {
        capture_outputs: usize,
        pointer_moves: Vec<(u32, u32, u32, u32)>,
    }
    let log = Arc::new(Mutex::new(IdleLog::default()));
    let srv_log = Arc::clone(&log);

    let server_thread = std::thread::spawn(move || {
        let mut srv = WlConn::from_stream(server_sock).unwrap();
        let mut registry_id = 0u32;
        let mut shm_id = 0u32;
        let mut screencopy_mgr_id = 0u32;
        let mut vptr_mgr_id = 0u32;
        let mut vptr_id = 0u32;
        let mut shm_file: Option<std::fs::File> = None;
        let mut armed_frame_id: Option<u32> = None;
        let out_w = 4u32;
        let out_h = 4u32;

        while let Ok(mut msg) = srv.recv() {
            match (msg.object_id, msg.opcode) {
                (1, 0) => {
                    let mut rd = WlReader::new(&mut msg);
                    let cb = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    srv.send(&WlBuilder::new().put_u32(0).finish(cb, 0))
                        .unwrap();
                }
                (1, 1) => {
                    let mut rd = WlReader::new(&mut msg);
                    registry_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    for (name, iface, ver) in [
                        (1u32, "wl_shm", 1u32),
                        (2, "wl_seat", 7),
                        (3, "wl_output", 4),
                        (4, "zwlr_screencopy_manager_v1", 3),
                        (5, "zwlr_virtual_pointer_manager_v1", 2),
                    ] {
                        srv.send(
                            &WlBuilder::new()
                                .put_u32(name)
                                .put_str(iface)
                                .put_u32(ver)
                                .finish(registry_id, 0),
                        )
                        .unwrap();
                    }
                }
                (id, 0) if id == registry_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _name = rd.u32().unwrap();
                    let iface = rd.str().unwrap();
                    let _ver = rd.u32().unwrap();
                    let new_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    match iface.as_str() {
                        "wl_shm" => shm_id = new_id,
                        "zwlr_screencopy_manager_v1" => screencopy_mgr_id = new_id,
                        "zwlr_virtual_pointer_manager_v1" => vptr_mgr_id = new_id,
                        _ => {}
                    }
                }
                (id, 0) if id == shm_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _pool_id = rd.u32().unwrap();
                    let _size = rd.i32().unwrap();
                    let fd = rd.take_fd().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    shm_file = Some(std::fs::File::from(fd));
                }
                (id, 0) if id == vptr_mgr_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _seat = rd.u32().unwrap();
                    vptr_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                }
                (id, 0) if id == screencopy_mgr_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let frame_id = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    srv_log.lock().unwrap().capture_outputs += 1;
                    srv.send(
                        &WlBuilder::new()
                            .put_u32(0)
                            .put_u32(out_w)
                            .put_u32(out_h)
                            .put_u32(out_w * 4)
                            .finish(frame_id, 0),
                    )
                    .unwrap();
                    srv.send(&WlBuilder::new().finish(frame_id, 6)).unwrap();
                }
                // copy_with_damage (opcode 2): stay idle until pointer_move triggers damage!
                (frame_id, 2) if frame_id != vptr_id => {
                    srv.reclaim_fds(msg.fds);
                    armed_frame_id = Some(frame_id);
                }
                // motion_absolute triggers compositor damage on the armed copy_with_damage frame!
                (id, 1) if id == vptr_id => {
                    let mut rd = WlReader::new(&mut msg);
                    let _time = rd.u32().unwrap();
                    let x = rd.u32().unwrap();
                    let y = rd.u32().unwrap();
                    let ew = rd.u32().unwrap();
                    let eh = rd.u32().unwrap();
                    srv.reclaim_fds(rd.into_remaining_fds());
                    srv_log.lock().unwrap().pointer_moves.push((x, y, ew, eh));
                    if let Some(frame_id) = armed_frame_id.take() {
                        if let Some(f) = shm_file.as_mut() {
                            let _ = f.seek(std::io::SeekFrom::Start(0));
                            let pixels = vec![0x77u8; (out_w * out_h * 4) as usize];
                            let _ = f.write_all(&pixels);
                            let _ = f.flush();
                        }
                        srv.send(&WlBuilder::new().put_u32(0).finish(frame_id, 1))
                            .unwrap();
                        srv.send(
                            &WlBuilder::new()
                                .put_u32(1)
                                .put_u32(1)
                                .put_u32(2)
                                .put_u32(2)
                                .finish(frame_id, 4),
                        )
                        .unwrap();
                        srv.send(
                            &WlBuilder::new()
                                .put_u32(0)
                                .put_u32(0)
                                .put_u32(0)
                                .finish(frame_id, 2),
                        )
                        .unwrap();
                    }
                }
                _ => {
                    srv.reclaim_fds(msg.fds);
                }
            }
        }
    });

    let conn = WlConn::from_stream(client_sock).unwrap();
    let mut backend = WaylandBackend::from_conn(
        conn,
        DisplayGeometry {
            width: 4,
            height: 4,
            scale_x100: 100,
        },
    )
    .unwrap();

    // 1. While idle, polling returns Ok(None) promptly (no EAGAIN error, no 5s stall).
    let start = std::time::Instant::now();
    let idle1 = backend
        .capture_frame_poll(false, Duration::from_millis(15))
        .expect("idle copy_with_damage must not error");
    assert!(idle1.is_none());
    assert!(
        start.elapsed() < Duration::from_millis(250),
        "idle poll stalled too long: {:?}",
        start.elapsed()
    );

    // 2. Subsequent idle polls reuse the already-armed frame without leaking capture_output.
    let idle2 = backend
        .capture_frame_poll(false, Duration::from_millis(10))
        .expect("second idle poll must not error");
    assert!(idle2.is_none());

    // 3. Injecting pointer input while armed triggers damage; even if poll_clipboard runs
    //    before capture_frame_poll, the ready frame must not be dropped.
    backend.pointer_move(400, 300, 1280, 800).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let _ = backend.poll_clipboard().unwrap();

    let frame = backend
        .capture_frame_poll(false, Duration::from_millis(200))
        .expect("frame after pointer damage must succeed")
        .expect("expected damaged tile from armed copy_with_damage");
    assert_eq!(frame.tiles.len(), 1);
    assert_eq!(
        (
            frame.tiles[0].x,
            frame.tiles[0].y,
            frame.tiles[0].width,
            frame.tiles[0].height
        ),
        (1, 1, 2, 2)
    );

    drop(backend);
    server_thread.join().unwrap();

    let rec = log.lock().unwrap();
    assert_eq!(
        rec.capture_outputs, 1,
        "idle polls must reuse the single armed capture_output frame"
    );
    assert_eq!(rec.pointer_moves, vec![(400, 300, 1280, 800)]);
}

/// Regression test verifying that `serve_display_conn` delivers pointer moves
/// and clicks without idle stalls, preserves click ordering relative to coalesced
/// moves, and never emits spurious ErrorNotice frames while idle.
#[tokio::test]
async fn display_session_coalesces_pointer_moves_and_never_stalls_when_idle() {
    struct EventDrivenBackend {
        geom: DisplayGeometry,
        recorded: Arc<Mutex<RecordedInputs>>,
        dirty: bool,
    }

    impl DisplayBackend for EventDrivenBackend {
        fn geometry(&self) -> DisplayGeometry {
            self.geom
        }

        fn capabilities(&self) -> u32 {
            CAP_RAW_BGRA | CAP_RESIZE
        }

        fn capture_frame(&mut self, full_keyframe: bool) -> Result<Option<CapturedFrame>, String> {
            self.capture_frame_poll(full_keyframe, Duration::from_millis(4))
        }

        fn capture_frame_poll(
            &mut self,
            full_keyframe: bool,
            _wait: Duration,
        ) -> Result<Option<CapturedFrame>, String> {
            if !full_keyframe && !self.dirty {
                return Ok(None);
            }
            self.dirty = false;
            Ok(Some(CapturedFrame {
                timestamp_us: 42,
                width: self.geom.width,
                height: self.geom.height,
                scale_x100: self.geom.scale_x100,
                tiles: vec![Tile {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                    stride: 8,
                    encoding: TileEncoding::RawBgra,
                    data: Bytes::from(vec![0xAA; 16]),
                }],
            }))
        }

        fn resize(
            &mut self,
            width: u32,
            height: u32,
            scale_x100: u16,
        ) -> Result<DisplayGeometry, String> {
            self.geom = DisplayGeometry {
                width,
                height,
                scale_x100,
            };
            self.dirty = true;
            Ok(self.geom)
        }

        fn pointer_move(
            &mut self,
            x: u32,
            y: u32,
            extent_w: u32,
            extent_h: u32,
        ) -> Result<(), String> {
            self.recorded
                .lock()
                .unwrap()
                .moves
                .push((x, y, extent_w, extent_h));
            self.dirty = true;
            Ok(())
        }

        fn pointer_button(&mut self, button: u32, pressed: bool) -> Result<(), String> {
            self.recorded
                .lock()
                .unwrap()
                .buttons
                .push((button, pressed));
            self.dirty = true;
            Ok(())
        }

        fn pointer_scroll(&mut self, _axis: ScrollAxis, _delta_120: i32) -> Result<(), String> {
            Ok(())
        }

        fn key_event(&mut self, _evdev_keycode: u32, _pressed: bool) -> Result<(), String> {
            Ok(())
        }

        fn modifiers(&mut self, _: u32, _: u32, _: u32, _: u32) -> Result<(), String> {
            Ok(())
        }

        fn set_clipboard(&mut self, _mime: String, _data: Bytes) -> Result<(), String> {
            Ok(())
        }

        fn poll_clipboard(&mut self) -> Result<Option<(String, Bytes)>, String> {
            Ok(None)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let recorded = Arc::new(Mutex::new(RecordedInputs::default()));
    let rec_factory = Arc::clone(&recorded);
    let mgr = Arc::new(DesktopManager::with_backend_factory(
        dir.path().to_path_buf(),
        Arc::new(move |info| {
            Ok(Box::new(EventDrivenBackend {
                geom: info.geometry,
                recorded: Arc::clone(&rec_factory),
                dirty: true,
            }))
        }),
    ));
    mgr.register_external_desktop(vesper_guest_agent::display::DesktopRuntimeInfo {
        runtime_dir: dir.path().to_path_buf(),
        wayland_display: "wayland-0".into(),
        geometry: DisplayGeometry {
            width: 1280,
            height: 800,
            scale_x100: 100,
        },
    });

    let disp_sock = dir.path().join("display-idle.sock");
    let mut ln = tokio::net::UnixListener::bind(&disp_sock).unwrap();
    let cancel = CancellationToken::new();
    let ln_mgr = Arc::clone(&mgr);
    let ln_cancel = cancel.clone();
    let ln_task = tokio::spawn(async move { ln_mgr.serve_listener(&mut ln, ln_cancel).await });

    let mut conn = tokio::net::UnixStream::connect(&disp_sock).await.unwrap();
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::ClientHello {
            proto_version: DISPLAY_PROTO_VERSION,
            width: 1280,
            height: 800,
            scale_x100: 100,
            preferred_encoding: TileEncoding::RawBgra,
            capabilities: CAP_RAW_BGRA | CAP_RESIZE,
        },
    )
    .await
    .unwrap();

    // ServerHello + initial keyframe.
    let _hello = read_server_msg(&mut conn).await.unwrap();
    let initial = tokio::time::timeout(Duration::from_secs(1), read_server_msg(&mut conn))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(initial, DisplayServerMsg::FrameTiles(_)));

    // Sit idle briefly: no ErrorNotice should be emitted.
    let idle_read =
        tokio::time::timeout(Duration::from_millis(60), read_server_msg(&mut conn)).await;
    assert!(
        idle_read.is_err(),
        "expected silence while idle, got: {idle_read:?}"
    );

    // Send a burst of pointer moves followed by a click.
    for x in [100u32, 200, 300, 450] {
        write_client_msg(
            &mut conn,
            &DisplayClientMsg::PointerMove {
                x,
                y: 250,
                extent_w: 1280,
                extent_h: 800,
            },
        )
        .await
        .unwrap();
    }
    write_client_msg(
        &mut conn,
        &DisplayClientMsg::PointerButton {
            button: 0x110,
            pressed: true,
        },
    )
    .await
    .unwrap();

    // Expect a damaged frame promptly (well under 500ms) and zero errors.
    let msg = tokio::time::timeout(Duration::from_millis(500), read_server_msg(&mut conn))
        .await
        .expect("damaged frame after pointer input must arrive promptly")
        .unwrap();
    assert!(
        matches!(msg, DisplayServerMsg::FrameTiles(_)),
        "expected FrameTiles, got {msg:?}"
    );

    // Give the worker a moment to finish draining the click if it arrived right after the frame.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(300);
    while recorded.lock().unwrap().buttons.is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    {
        let rec = recorded.lock().unwrap();
        assert_eq!(rec.buttons, vec![(0x110, true)]);
        assert_eq!(
            rec.moves.last().copied(),
            Some((450, 250, 1280, 800)),
            "final pointer coordinate before click must be preserved"
        );
    }

    drop(conn);
    cancel.cancel();
    let _ = ln_task.await;
}
