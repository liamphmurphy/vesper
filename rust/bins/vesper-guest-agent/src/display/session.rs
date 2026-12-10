//! Async `PORT_DISPLAY` session handler: negotiates `ClientHello`/`ServerHello`,
//! streams dirty-rectangle frames from a [`DisplayBackend`] with bounded
//! backpressure, and dispatches live resize, pointer, keyboard, clipboard, and
//! ping requests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::display::{
    DISPLAY_PROTO_VERSION, DisplayClientMsg, DisplayServerMsg, FrameTiles, PixelFormat, ScrollAxis,
    read_client_msg, write_server_msg,
};

use crate::display::wayland::{DisplayBackend, DisplayGeometry};

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Internal command queued from the async reader task to the dedicated blocking
/// Wayland worker thread.
enum WorkerCmd {
    Resize {
        width: u32,
        height: u32,
        scale_x100: u16,
        reply: oneshot::Sender<Result<DisplayGeometry, String>>,
    },
    PointerMove {
        x: u32,
        y: u32,
        extent_w: u32,
        extent_h: u32,
    },
    PointerButton {
        button: u32,
        pressed: bool,
    },
    PointerScroll {
        axis: ScrollAxis,
        delta_120: i32,
    },
    KeyEvent {
        evdev_keycode: u32,
        pressed: bool,
    },
    Modifiers {
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    },
    ClipboardSet {
        mime_type: String,
        data: Bytes,
    },
    RequestKeyframe,
    Shutdown,
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
}

/// Runs one `PORT_DISPLAY` viewer session to completion.
pub async fn serve_display_conn<C>(
    conn: C,
    mut backend: Box<dyn DisplayBackend>,
    cancel: CancellationToken,
) where
    C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(conn);

    // 1. Handshake: expect ClientHello first.
    let hello = match tokio::time::timeout(HELLO_TIMEOUT, read_client_msg(&mut reader)).await {
        Ok(Ok(DisplayClientMsg::ClientHello {
            proto_version,
            width,
            height,
            scale_x100,
            ..
        })) => (proto_version, width, height, scale_x100),
        Ok(Ok(_)) => {
            let _ = write_server_msg(
                &mut writer,
                &DisplayServerMsg::ErrorNotice {
                    code: 400,
                    message: "expected ClientHello as first message".into(),
                },
            )
            .await;
            return;
        }
        Ok(Err(e)) => {
            tracing::debug!(err = %e, "display handshake read failed");
            return;
        }
        Err(_) => {
            tracing::debug!("display handshake timed out");
            return;
        }
    };

    let (client_ver, req_w, req_h, req_scale) = hello;
    if client_ver != DISPLAY_PROTO_VERSION {
        let _ = write_server_msg(
            &mut writer,
            &DisplayServerMsg::ErrorNotice {
                code: 426,
                message: format!(
                    "unsupported display protocol version {client_ver} (expected {DISPLAY_PROTO_VERSION})"
                ),
            },
        )
        .await;
        return;
    }

    // Apply initial geometry if the backend supports resize.
    let (geom, caps) = {
        let initial_caps = backend.capabilities();
        let geom = if req_w > 0 && req_h > 0 {
            match backend.resize(req_w, req_h, req_scale.max(100)) {
                Ok(g) => g,
                Err(_) => backend.geometry(),
            }
        } else {
            backend.geometry()
        };
        (geom, initial_caps)
    };

    if let Err(e) = write_server_msg(
        &mut writer,
        &DisplayServerMsg::ServerHello {
            proto_version: DISPLAY_PROTO_VERSION,
            width: geom.width,
            height: geom.height,
            scale_x100: geom.scale_x100,
            pixel_format: PixelFormat::Bgra8888,
            capabilities: caps,
        },
    )
    .await
    {
        tracing::debug!(err = %e, "write ServerHello failed");
        return;
    }

    // Bounded outbound channels:
    // - `ctrl_tx`: control messages (Pong, Clipboard, ErrorNotice) are never dropped.
    // - `frame_tx`: capacity 2 so slow WAN clients trigger stale-frame dropping
    //   instead of unbounded guest memory growth.
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<DisplayServerMsg>(32);
    let (frame_tx, mut frame_rx) = mpsc::channel::<DisplayServerMsg>(2);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<WorkerCmd>(128);
    let session_cancel = cancel.child_token();
    let keyframe_needed = Arc::new(AtomicBool::new(true));

    // Writer task serializes all outbound frames onto the socket.
    let writer_cancel = session_cancel.clone();
    let writer_task = tokio::spawn(async move {
        loop {
            let next_msg = tokio::select! {
                biased;
                () = writer_cancel.cancelled() => break,
                msg = ctrl_rx.recv() => msg,
                msg = frame_rx.recv() => msg,
            };
            let Some(msg) = next_msg else {
                break;
            };
            if write_server_msg(&mut writer, &msg).await.is_err() {
                writer_cancel.cancel();
                break;
            }
        }
    });

    // Dedicated blocking worker thread owns `backend` (Wayland Unix socket + mmap).
    let worker_cancel = session_cancel.clone();
    let worker_ctrl_tx = ctrl_tx.clone();
    let worker_frame_tx = frame_tx.clone();
    let worker_keyframe = Arc::clone(&keyframe_needed);
    let worker_task = tokio::task::spawn_blocking(move || {
        let mut seq: u64 = 0;
        let mut last_capture = std::time::Instant::now()
            .checked_sub(FRAME_INTERVAL)
            .unwrap_or_else(std::time::Instant::now);

        while !worker_cancel.is_cancelled() {
            // Drain all pending control/input commands first for lowest input latency.
            loop {
                match cmd_rx.try_recv() {
                    Ok(WorkerCmd::Shutdown) => return,
                    Ok(WorkerCmd::RequestKeyframe) => {
                        worker_keyframe.store(true, Ordering::SeqCst);
                    }
                    Ok(WorkerCmd::Resize {
                        width,
                        height,
                        scale_x100,
                        reply,
                    }) => {
                        let res = backend.resize(width, height, scale_x100);
                        if res.is_ok() {
                            worker_keyframe.store(true, Ordering::SeqCst);
                        }
                        let _ = reply.send(res);
                    }
                    Ok(WorkerCmd::PointerMove {
                        x,
                        y,
                        extent_w,
                        extent_h,
                    }) => {
                        let _ = backend.pointer_move(x, y, extent_w, extent_h);
                    }
                    Ok(WorkerCmd::PointerButton { button, pressed }) => {
                        let _ = backend.pointer_button(button, pressed);
                    }
                    Ok(WorkerCmd::PointerScroll { axis, delta_120 }) => {
                        let _ = backend.pointer_scroll(axis, delta_120);
                    }
                    Ok(WorkerCmd::KeyEvent {
                        evdev_keycode,
                        pressed,
                    }) => {
                        let _ = backend.key_event(evdev_keycode, pressed);
                    }
                    Ok(WorkerCmd::Modifiers {
                        depressed,
                        latched,
                        locked,
                        group,
                    }) => {
                        let _ = backend.modifiers(depressed, latched, locked, group);
                    }
                    Ok(WorkerCmd::ClipboardSet { mime_type, data }) => {
                        let _ = backend.set_clipboard(mime_type, data);
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => return,
                }
            }

            // Poll guest clipboard changes.
            if let Ok(Some((mime_type, data))) = backend.poll_clipboard() {
                let _ =
                    worker_ctrl_tx.try_send(DisplayServerMsg::ClipboardData { mime_type, data });
            }

            // Capture a frame when paced (60fps) or a keyframe was explicitly requested.
            let need_kf = worker_keyframe.load(Ordering::SeqCst);
            if need_kf || last_capture.elapsed() >= FRAME_INTERVAL {
                last_capture = std::time::Instant::now();
                match backend.capture_frame(need_kf) {
                    Ok(Some(captured)) => {
                        worker_keyframe.store(false, Ordering::SeqCst);
                        seq = seq.saturating_add(1);
                        let msg = DisplayServerMsg::FrameTiles(FrameTiles {
                            seq,
                            timestamp_us: captured.timestamp_us,
                            width: captured.width,
                            height: captured.height,
                            scale_x100: captured.scale_x100,
                            tiles: captured.tiles,
                        });
                        // Drop stale frames if the outbound channel is full (backpressure),
                        // but preserve keyframe requests so the next capture sends a clean full frame.
                        if worker_frame_tx.try_send(msg).is_err() && need_kf {
                            worker_keyframe.store(true, Ordering::SeqCst);
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let _ = worker_ctrl_tx.try_send(DisplayServerMsg::ErrorNotice {
                            code: 500,
                            message: e,
                        });
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    });

    // Reader loop processes incoming host messages until EOF or cancellation.
    loop {
        let next = tokio::select! {
            () = session_cancel.cancelled() => break,
            msg = read_client_msg(&mut reader) => msg,
        };
        let msg = match next {
            Ok(m) => m,
            Err(_) => break,
        };
        match msg {
            DisplayClientMsg::ClientHello { .. } => {
                // Ignore duplicate hellos on an already-negotiated connection.
            }
            DisplayClientMsg::Resize {
                width,
                height,
                scale_x100,
            } => {
                let (reply_tx, reply_rx) = oneshot::channel();
                if cmd_tx
                    .send(WorkerCmd::Resize {
                        width,
                        height,
                        scale_x100,
                        reply: reply_tx,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
                if let Ok(Err(e)) = reply_rx.await {
                    let _ = ctrl_tx
                        .send(DisplayServerMsg::ErrorNotice {
                            code: 501,
                            message: e,
                        })
                        .await;
                }
            }
            DisplayClientMsg::PointerMove {
                x,
                y,
                extent_w,
                extent_h,
            } => {
                let _ = cmd_tx
                    .send(WorkerCmd::PointerMove {
                        x,
                        y,
                        extent_w,
                        extent_h,
                    })
                    .await;
            }
            DisplayClientMsg::PointerButton { button, pressed } => {
                let _ = cmd_tx
                    .send(WorkerCmd::PointerButton { button, pressed })
                    .await;
            }
            DisplayClientMsg::PointerScroll { axis, delta_120 } => {
                let _ = cmd_tx
                    .send(WorkerCmd::PointerScroll { axis, delta_120 })
                    .await;
            }
            DisplayClientMsg::KeyEvent {
                evdev_keycode,
                pressed,
            } => {
                let _ = cmd_tx
                    .send(WorkerCmd::KeyEvent {
                        evdev_keycode,
                        pressed,
                    })
                    .await;
            }
            DisplayClientMsg::Modifiers {
                depressed,
                latched,
                locked,
                group,
            } => {
                let _ = cmd_tx
                    .send(WorkerCmd::Modifiers {
                        depressed,
                        latched,
                        locked,
                        group,
                    })
                    .await;
            }
            DisplayClientMsg::ClipboardSet { mime_type, data } => {
                let _ = cmd_tx
                    .send(WorkerCmd::ClipboardSet { mime_type, data })
                    .await;
            }
            DisplayClientMsg::RequestKeyframe => {
                keyframe_needed.store(true, Ordering::SeqCst);
                let _ = cmd_tx.send(WorkerCmd::RequestKeyframe).await;
            }
            DisplayClientMsg::Ping { nonce } => {
                let _ = ctrl_tx
                    .send(DisplayServerMsg::Pong {
                        nonce,
                        guest_time_us: now_us(),
                    })
                    .await;
            }
        }
    }

    session_cancel.cancel();
    let _ = cmd_tx.try_send(WorkerCmd::Shutdown);
    drop(cmd_tx);
    drop(ctrl_tx);
    drop(frame_tx);
    let _ = worker_task.await;
    let _ = writer_task.await;
}
