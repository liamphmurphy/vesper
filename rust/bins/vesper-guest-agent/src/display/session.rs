//! Async `PORT_DISPLAY` session handler: negotiates `ClientHello`/`ServerHello`,
//! streams dirty-rectangle frames from a [`DisplayBackend`] with bounded
//! backpressure, and dispatches live resize, pointer, keyboard, clipboard, and
//! ping requests.

use std::io::{Cursor as IoCursor, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, ImageEncoder, ImageFormat};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::display::{
    AudioCodec, CAP_AUDIO_OPUS, CAP_JPEG, CAP_WEBP, CAP_ZLIB_BGRA, DISPLAY_PROTO_VERSION,
    DisplayClientMsg, DisplayServerMsg, FrameTiles, PixelFormat, ScrollAxis, Tile, TileEncoding,
    read_client_msg, write_server_msg,
};

use crate::display::wayland::{DisplayBackend, DisplayGeometry};

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const CAPTURE_POLL_WAIT: Duration = Duration::from_millis(4);
const KEYFRAME_POLL_WAIT: Duration = Duration::from_millis(50);
const ADAPTIVE_JPEG_QUALITY: u8 = 78;
const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u8 = 2;
/// 20ms stereo 16-bit PCM packet = 48000 * 2 * 2 / 50 = 3840 bytes.
const AUDIO_PACKET_BYTES: usize = 3840;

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
            preferred_encoding,
            capabilities: client_caps,
        })) => (
            proto_version,
            width,
            height,
            scale_x100,
            preferred_encoding,
            client_caps,
        ),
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

    let (client_ver, req_w, req_h, req_scale, preferred_encoding, client_caps) = hello;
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
        let initial_caps =
            backend.capabilities() | CAP_ZLIB_BGRA | CAP_JPEG | CAP_WEBP | CAP_AUDIO_OPUS;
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
    // - `audio_tx`: capacity 8 (~160ms) so audio stays low-latency without stalling frames.
    // - `frame_tx`: capacity 2 so slow WAN clients trigger stale-frame dropping
    //   instead of unbounded guest memory growth.
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<DisplayServerMsg>(32);
    let (audio_tx, mut audio_rx) = mpsc::channel::<DisplayServerMsg>(8);
    let (frame_tx, mut frame_rx) = mpsc::channel::<DisplayServerMsg>(2);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<WorkerCmd>(128);
    let session_cancel = cancel.child_token();
    let keyframe_needed = Arc::new(AtomicBool::new(true));

    // Optional guest audio monitor capture (PipeWire `pw-cat` -> PCM S16LE packets)
    // when the client advertises audio support. Silently exits if no audio server exists.
    let audio_task = if (client_caps & CAP_AUDIO_OPUS) != 0 {
        let audio_cancel = session_cancel.clone();
        let tx = audio_tx.clone();
        Some(tokio::spawn(async move {
            pump_guest_audio(tx, audio_cancel).await;
        }))
    } else {
        None
    };

    // Writer task serializes all outbound frames onto the socket.
    let writer_cancel = session_cancel.clone();
    let writer_task = tokio::spawn(async move {
        loop {
            let next_msg = tokio::select! {
                biased;
                () = writer_cancel.cancelled() => break,
                msg = ctrl_rx.recv() => msg,
                msg = audio_rx.recv() => msg,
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
    let can_adapt_jpeg = (client_caps & CAP_JPEG) != 0;
    let worker_task = tokio::task::spawn_blocking(move || {
        let mut seq: u64 = 0;
        let mut active_encoding = preferred_encoding;
        let mut drop_streak: u32 = 0;
        let mut smooth_streak: u32 = 0;

        while !worker_cancel.is_cancelled() {
            // Drain all pending control/input commands first for lowest input latency.
            // Coalesce back-to-back PointerMove events (flushing before any click,
            // scroll, key, or resize so relative ordering is preserved).
            let mut pending_move: Option<(u32, u32, u32, u32)> = None;
            let flush_move =
                |backend: &mut Box<dyn DisplayBackend>,
                 pending: &mut Option<(u32, u32, u32, u32)>| {
                    if let Some((x, y, extent_w, extent_h)) = pending.take() {
                        let _ = backend.pointer_move(x, y, extent_w, extent_h);
                    }
                };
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
                        flush_move(&mut backend, &mut pending_move);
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
                        pending_move = Some((x, y, extent_w, extent_h));
                    }
                    Ok(WorkerCmd::PointerButton { button, pressed }) => {
                        flush_move(&mut backend, &mut pending_move);
                        let _ = backend.pointer_button(button, pressed);
                    }
                    Ok(WorkerCmd::PointerScroll { axis, delta_120 }) => {
                        flush_move(&mut backend, &mut pending_move);
                        let _ = backend.pointer_scroll(axis, delta_120);
                    }
                    Ok(WorkerCmd::KeyEvent {
                        evdev_keycode,
                        pressed,
                    }) => {
                        flush_move(&mut backend, &mut pending_move);
                        let _ = backend.key_event(evdev_keycode, pressed);
                    }
                    Ok(WorkerCmd::Modifiers {
                        depressed,
                        latched,
                        locked,
                        group,
                    }) => {
                        flush_move(&mut backend, &mut pending_move);
                        let _ = backend.modifiers(depressed, latched, locked, group);
                    }
                    Ok(WorkerCmd::ClipboardSet { mime_type, data }) => {
                        let _ = backend.set_clipboard(mime_type, data);
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => return,
                }
            }
            flush_move(&mut backend, &mut pending_move);

            // Poll guest clipboard changes (non-blocking).
            if let Ok(Some((mime_type, data))) = backend.poll_clipboard() {
                let _ =
                    worker_ctrl_tx.try_send(DisplayServerMsg::ClipboardData { mime_type, data });
            }

            // Keep a `copy_with_damage` armed continuously with a short poll budget
            // so input events are never starved while idle AND frames wake immediately
            // when the compositor commits damage.
            let need_kf = worker_keyframe.load(Ordering::SeqCst);
            let poll_wait = if need_kf {
                KEYFRAME_POLL_WAIT
            } else {
                CAPTURE_POLL_WAIT
            };
            let poll_start = std::time::Instant::now();
            match backend.capture_frame_poll(need_kf, poll_wait) {
                Ok(Some(captured)) => {
                    worker_keyframe.store(false, Ordering::SeqCst);
                    seq = seq.saturating_add(1);
                    let tiles = encode_tiles(captured.tiles, active_encoding);
                    let msg = DisplayServerMsg::FrameTiles(FrameTiles {
                        seq,
                        timestamp_us: captured.timestamp_us,
                        width: captured.width,
                        height: captured.height,
                        scale_x100: captured.scale_x100,
                        tiles,
                    });
                    // Drop stale frames if the outbound channel is full (backpressure),
                    // ALWAYS request a full keyframe so missed delta tiles cannot leave
                    // ghost cursors or stale regions, and adapt down to JPEG on sustained
                    // congestion when the viewer advertised CAP_JPEG.
                    if worker_frame_tx.try_send(msg).is_err() {
                        worker_keyframe.store(true, Ordering::SeqCst);
                        smooth_streak = 0;
                        drop_streak = drop_streak.saturating_add(1);
                        if can_adapt_jpeg
                            && drop_streak >= 3
                            && matches!(
                                active_encoding,
                                TileEncoding::RawBgra | TileEncoding::ZlibBgra
                            )
                        {
                            active_encoding = TileEncoding::Jpeg;
                            drop_streak = 0;
                        }
                    } else {
                        drop_streak = 0;
                        smooth_streak = smooth_streak.saturating_add(1);
                        if smooth_streak >= 120 && active_encoding != preferred_encoding {
                            active_encoding = preferred_encoding;
                            smooth_streak = 0;
                        }
                    }
                }
                Ok(None) => {
                    // Avoid busy-spinning when a mock backend returns immediately without blocking.
                    if poll_start.elapsed() < Duration::from_millis(1) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                Err(e) => {
                    worker_keyframe.store(true, Ordering::SeqCst);
                    let _ = worker_ctrl_tx.try_send(DisplayServerMsg::ErrorNotice {
                        code: 500,
                        message: e,
                    });
                    std::thread::sleep(Duration::from_millis(100));
                }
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
    drop(audio_tx);
    drop(frame_tx);
    if let Some(task) = audio_task {
        let _ = task.await;
    }
    let _ = worker_task.await;
    let _ = writer_task.await;
}

/// Re-encodes `RawBgra` tiles into the negotiated wire codec (`ZlibBgra`, `Jpeg`, or `Webp`),
/// falling back cleanly to the original raw tile if encoding fails or produces a larger buffer.
pub(crate) fn encode_tiles(tiles: Vec<Tile>, target: TileEncoding) -> Vec<Tile> {
    if target == TileEncoding::RawBgra {
        return tiles;
    }
    tiles
        .into_iter()
        .map(|tile| encode_one_tile(tile, target))
        .collect()
}

fn encode_one_tile(tile: Tile, target: TileEncoding) -> Tile {
    if tile.encoding != TileEncoding::RawBgra || tile.width == 0 || tile.height == 0 {
        return tile;
    }
    match target {
        TileEncoding::RawBgra => tile,
        TileEncoding::ZlibBgra => {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
            if enc.write_all(&tile.data).is_ok()
                && let Ok(compressed) = enc.finish()
                && compressed.len() < tile.data.len()
            {
                return Tile {
                    encoding: TileEncoding::ZlibBgra,
                    data: Bytes::from(compressed),
                    ..tile
                };
            }
            tile
        }
        TileEncoding::Jpeg => {
            let Some(rgb) = bgra_tile_to_rgb(&tile) else {
                return tile;
            };
            let mut out = Vec::new();
            let enc = JpegEncoder::new_with_quality(&mut out, ADAPTIVE_JPEG_QUALITY);
            if enc
                .write_image(&rgb, tile.width, tile.height, ColorType::Rgb8.into())
                .is_ok()
                && !out.is_empty()
            {
                return Tile {
                    stride: 0,
                    encoding: TileEncoding::Jpeg,
                    data: Bytes::from(out),
                    ..tile
                };
            }
            tile
        }
        TileEncoding::Webp => {
            let Some(rgba) = bgra_tile_to_rgba(&tile) else {
                return tile;
            };
            let mut out = IoCursor::new(Vec::new());
            if image::write_buffer_with_format(
                &mut out,
                &rgba,
                tile.width,
                tile.height,
                ColorType::Rgba8,
                ImageFormat::WebP,
            )
            .is_ok()
            {
                let bytes = out.into_inner();
                if !bytes.is_empty() {
                    return Tile {
                        stride: 0,
                        encoding: TileEncoding::Webp,
                        data: Bytes::from(bytes),
                        ..tile
                    };
                }
            }
            tile
        }
    }
}

fn bgra_tile_to_rgb(tile: &Tile) -> Option<Vec<u8>> {
    let w = usize::try_from(tile.width).ok()?;
    let h = usize::try_from(tile.height).ok()?;
    let stride = usize::try_from(tile.stride).ok()?;
    let row_bytes = w.checked_mul(4)?;
    if stride < row_bytes || tile.data.len() < stride.checked_mul(h)? {
        return None;
    }
    let mut rgb = Vec::with_capacity(w.checked_mul(h)?.checked_mul(3)?);
    for row in 0..h {
        let base = row * stride;
        let line = tile.data.get(base..base + row_bytes)?;
        for px in line.as_chunks::<4>().0 {
            rgb.push(px[2]); // R
            rgb.push(px[1]); // G
            rgb.push(px[0]); // B
        }
    }
    Some(rgb)
}

fn bgra_tile_to_rgba(tile: &Tile) -> Option<Vec<u8>> {
    let w = usize::try_from(tile.width).ok()?;
    let h = usize::try_from(tile.height).ok()?;
    let stride = usize::try_from(tile.stride).ok()?;
    let row_bytes = w.checked_mul(4)?;
    if stride < row_bytes || tile.data.len() < stride.checked_mul(h)? {
        return None;
    }
    let mut rgba = Vec::with_capacity(w.checked_mul(h)?.checked_mul(4)?);
    for row in 0..h {
        let base = row * stride;
        let line = tile.data.get(base..base + row_bytes)?;
        for px in line.as_chunks::<4>().0 {
            rgba.push(px[2]); // R
            rgba.push(px[1]); // G
            rgba.push(px[0]); // B
            rgba.push(px[3]); // A
        }
    }
    Some(rgba)
}

/// Captures PipeWire default monitor audio as 48 kHz stereo S16LE PCM packets
/// whenever `pw-cat` is present in the guest desktop image. Silently exits if
/// PipeWire is unavailable so minimal rootfs images remain unaffected.
async fn pump_guest_audio(tx: mpsc::Sender<DisplayServerMsg>, cancel: CancellationToken) {
    let mut cmd = tokio::process::Command::new("pw-cat");
    cmd.args([
        "--record",
        "--raw",
        "--rate",
        "48000",
        "--channels",
        "2",
        "--format",
        "s16",
        "-",
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.start_kill();
        return;
    };
    let mut buf = vec![0u8; AUDIO_PACKET_BYTES];
    loop {
        let read_res = tokio::select! {
            () = cancel.cancelled() => break,
            res = stdout.read(&mut buf) => res,
        };
        match read_res {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let pkt = DisplayServerMsg::AudioPacket {
                    timestamp_us: now_us(),
                    sample_rate: AUDIO_SAMPLE_RATE,
                    channels: AUDIO_CHANNELS,
                    codec: AudioCodec::PcmS16Le,
                    data: Bytes::copy_from_slice(&buf[..n]),
                };
                // Drop oldest/overflow audio smoothly rather than stalling display frames.
                let _ = tx.try_send(pkt);
            }
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

#[cfg(test)]
mod codec_tests {
    use super::*;

    fn sample_tile() -> Tile {
        let w = 64u32;
        let h = 64u32;
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let inside_win = (8..56).contains(&x) && (8..56).contains(&y);
                let (b, g, r) = if inside_win {
                    (0x30, 0x34, 0x3c)
                } else {
                    (0x14, 0x16, 0x1c)
                };
                bgra.extend_from_slice(&[b, g, r, 0xff]);
            }
        }
        Tile {
            x: 0,
            y: 0,
            width: w,
            height: h,
            stride: w * 4,
            encoding: TileEncoding::RawBgra,
            data: Bytes::from(bgra),
        }
    }

    #[test]
    fn encodes_zlib_jpeg_and_webp_tiles() {
        let raw = sample_tile();
        let zlib = encode_one_tile(raw.clone(), TileEncoding::ZlibBgra);
        assert_eq!(zlib.encoding, TileEncoding::ZlibBgra);
        assert!(zlib.data.len() < raw.data.len());

        let jpeg = encode_one_tile(raw.clone(), TileEncoding::Jpeg);
        assert_eq!(jpeg.encoding, TileEncoding::Jpeg);
        assert_eq!(jpeg.stride, 0);
        assert!(jpeg.data.starts_with(&[0xff, 0xd8]));

        let webp = encode_one_tile(raw, TileEncoding::Webp);
        assert_eq!(webp.encoding, TileEncoding::Webp);
        assert_eq!(webp.stride, 0);
        assert!(webp.data.starts_with(b"RIFF"));
    }
}
