//! Portable binary display decoder, framebuffer compositor, and macOS
//! `CGKeyCode -> Linux evdev` keymap for Vesper's graphical microVM viewer.
//!
//! Speaks the exact 6-byte binary framing defined in `vesper-guest-proto::display`
//! (`[msg_type u8][flags u8][payload_len u32 BE][payload]`) so `MTKView` in
//! `macos/Sources/Vesper/Native/Desktop/` stays a thin GPU presentation shell.

use std::fmt;
use std::io::{Cursor as IoCursor, Read};
use std::sync::{Arc, Mutex};

use flate2::read::ZlibDecoder;
use image::{ColorType, ImageFormat};

const DISPLAY_PROTO_VERSION: u16 = 1;
const DISPLAY_HEADER_SIZE: usize = 6;
const MAX_DISPLAY_FRAME_SIZE: usize = 32 << 20;
const MAX_DISPLAY_DIMENSION: u32 = 8192;
const MAX_TILES_PER_FRAME: usize = 1024;

// Capability bits (mirrors vesper-guest-proto::display).
const CAP_RAW_BGRA: u32 = 1 << 0;
const CAP_ZLIB_BGRA: u32 = 1 << 1;
const CAP_JPEG: u32 = 1 << 2;
const CAP_WEBP: u32 = 1 << 3;
const CAP_RESIZE: u32 = 1 << 4;
const CAP_CLIPBOARD: u32 = 1 << 5;
const CAP_AUDIO_OPUS: u32 = 1 << 6;

// Server -> Client message types.
const MSG_SERVER_HELLO: u8 = 0x01;
const MSG_FRAME_TILES: u8 = 0x02;
const MSG_CLIPBOARD_SERVER: u8 = 0x03;
const MSG_CURSOR_SHAPE: u8 = 0x04;
const MSG_AUDIO_PACKET: u8 = 0x05;
const MSG_PONG: u8 = 0x06;
const MSG_ERROR: u8 = 0x07;

// Client -> Server message types.
const MSG_CLIENT_HELLO: u8 = 0x81;
const MSG_RESIZE: u8 = 0x82;
const MSG_POINTER_MOVE: u8 = 0x83;
const MSG_POINTER_BUTTON: u8 = 0x84;
const MSG_POINTER_SCROLL: u8 = 0x85;
const MSG_KEY_EVENT: u8 = 0x86;
const MSG_MODIFIERS: u8 = 0x87;
const MSG_CLIPBOARD_CLIENT: u8 = 0x88;
const MSG_REQUEST_KEYFRAME: u8 = 0x89;
const MSG_PING: u8 = 0x8A;

/// Damaged rectangle updated inside [`DtDesktopDecoder`]'s backing BGRA8888 framebuffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct DtTileRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Decoded server event emitted by [`DtDesktopDecoder::apply_server_frame`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DtServerEvent {
    ServerHello {
        proto_version: u16,
        width: u32,
        height: u32,
        scale_x100: u16,
        capabilities: u32,
    },
    FrameUpdated {
        seq: u64,
        timestamp_us: u64,
        width: u32,
        height: u32,
        scale_x100: u16,
        dirty_rects: Vec<DtTileRect>,
        resized: bool,
    },
    Clipboard {
        mime_type: String,
        data: Vec<u8>,
    },
    AudioPacket {
        timestamp_us: u64,
        sample_rate: u32,
        channels: u8,
        /// `0` = Opus, `1` = PCM S16LE.
        codec: u8,
        data: Vec<u8>,
    },
    Pong {
        nonce: u64,
        guest_time_us: u64,
    },
    ErrorNotice {
        code: u16,
        message: String,
    },
    Ignored,
}

/// Wire decode error surfaced to Swift callers.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum DtDecodeError {
    InvalidFrame { reason: String },
}

impl fmt::Display for DtDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFrame { reason } => write!(f, "desktop decode error: {reason}"),
        }
    }
}

impl std::error::Error for DtDecodeError {}

fn invalid(reason: impl Into<String>) -> DtDecodeError {
    DtDecodeError::InvalidFrame {
        reason: reason.into(),
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DtDecodeError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| invalid("cursor overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| invalid("truncated display frame"))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, DtDecodeError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, DtDecodeError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, DtDecodeError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, DtDecodeError> {
        let b = self.take(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

#[derive(Default)]
struct DecoderState {
    width: u32,
    height: u32,
    scale_x100: u16,
    pixels: Vec<u8>,
}

/// Stateful BGRA8888 tile decoder and framebuffer compositor exported over UniFFI.
#[derive(uniffi::Object)]
pub struct DtDesktopDecoder {
    state: Mutex<DecoderState>,
}

#[uniffi::export]
impl DtDesktopDecoder {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(DecoderState::default()),
        })
    }

    pub fn framebuffer_width(&self) -> u32 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).width
    }

    pub fn framebuffer_height(&self) -> u32 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).height
    }

    /// Applies one binary `PORT_DISPLAY` server frame and updates the internal
    /// BGRA8888 framebuffer in place.
    pub fn apply_server_frame(&self, raw: Vec<u8>) -> Result<DtServerEvent, DtDecodeError> {
        if raw.len() < DISPLAY_HEADER_SIZE {
            return Err(invalid("frame shorter than 6-byte header"));
        }
        let msg_type = raw[0];
        let payload_len = u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]) as usize;
        if payload_len > MAX_DISPLAY_FRAME_SIZE {
            return Err(invalid(format!("frame too large: {payload_len}")));
        }
        if raw.len() != DISPLAY_HEADER_SIZE + payload_len {
            return Err(invalid("envelope length mismatch"));
        }
        let mut c = Cursor::new(&raw[DISPLAY_HEADER_SIZE..]);
        match msg_type {
            MSG_SERVER_HELLO => {
                let proto_version = c.u16()?;
                let width = c.u32()?;
                let height = c.u32()?;
                let scale_x100 = c.u16()?;
                let _pixel_format = c.u8()?;
                let _reserved = c.u8()?;
                let capabilities = c.u32()?;
                validate_dims(width, height)?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                resize_backing(&mut st, width, height, scale_x100)?;
                Ok(DtServerEvent::ServerHello {
                    proto_version,
                    width,
                    height,
                    scale_x100,
                    capabilities,
                })
            }
            MSG_FRAME_TILES => {
                let seq = c.u64()?;
                let timestamp_us = c.u64()?;
                let width = c.u32()?;
                let height = c.u32()?;
                validate_dims(width, height)?;
                let scale_x100 = c.u16()?;
                let tile_count = usize::from(c.u16()?);
                if tile_count > MAX_TILES_PER_FRAME {
                    return Err(invalid("too many tiles in frame"));
                }

                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let resized = st.width != width || st.height != height;
                if resized || st.pixels.is_empty() {
                    resize_backing(&mut st, width, height, scale_x100)?;
                } else {
                    st.scale_x100 = scale_x100;
                }

                let fb_stride = (width as usize) * 4;
                let mut dirty_rects = Vec::with_capacity(tile_count);
                for _ in 0..tile_count {
                    let tx = c.u32()?;
                    let ty = c.u32()?;
                    let tw = c.u32()?;
                    let th = c.u32()?;
                    let stride = c.u32()?;
                    let encoding = c.u8()?;
                    let _r0 = c.u8()?;
                    let _r1 = c.u16()?;
                    let data_len = c.u32()? as usize;
                    let data = c.take(data_len)?;

                    if tw == 0 || th == 0 {
                        return Err(invalid("empty tile"));
                    }
                    let end_x = tx
                        .checked_add(tw)
                        .ok_or_else(|| invalid("tile x overflow"))?;
                    let end_y = ty
                        .checked_add(th)
                        .ok_or_else(|| invalid("tile y overflow"))?;
                    if end_x > width || end_y > height {
                        return Err(invalid("tile exceeds framebuffer bounds"));
                    }

                    match encoding {
                        // RawBgra (0)
                        0 => {
                            blit_bgra_tile(
                                &mut st.pixels,
                                fb_stride,
                                tx,
                                ty,
                                tw,
                                th,
                                stride,
                                data,
                            )?;
                            dirty_rects.push(DtTileRect {
                                x: tx,
                                y: ty,
                                width: tw,
                                height: th,
                            });
                        }
                        // ZlibBgra (1)
                        1 => {
                            let expected = (stride as usize)
                                .checked_mul(th as usize)
                                .ok_or_else(|| invalid("zlib tile size overflow"))?;
                            if expected > MAX_DISPLAY_FRAME_SIZE {
                                return Err(invalid("zlib tile exceeds max size"));
                            }
                            let mut raw_buf = Vec::with_capacity(expected);
                            let mut dec = ZlibDecoder::new(data);
                            dec.read_to_end(&mut raw_buf)
                                .map_err(|_| invalid("invalid zlib tile payload"))?;
                            blit_bgra_tile(
                                &mut st.pixels,
                                fb_stride,
                                tx,
                                ty,
                                tw,
                                th,
                                stride,
                                &raw_buf,
                            )?;
                            dirty_rects.push(DtTileRect {
                                x: tx,
                                y: ty,
                                width: tw,
                                height: th,
                            });
                        }
                        // Jpeg (2) | Webp (3)
                        2 | 3 => {
                            let fmt = if encoding == 2 {
                                ImageFormat::Jpeg
                            } else {
                                ImageFormat::WebP
                            };
                            let img = image::load_from_memory_with_format(data, fmt)
                                .map_err(|_| invalid("failed to decode compressed tile"))?
                                .to_rgba8();
                            if img.width() != tw || img.height() != th {
                                return Err(invalid("decoded tile dimension mismatch"));
                            }
                            let rgba = img.as_raw();
                            let row_pixels = tw as usize;
                            for row in 0..(th as usize) {
                                let dst_off = ((ty as usize) + row) * fb_stride + (tx as usize) * 4;
                                let src_off = row * row_pixels * 4;
                                for px in 0..row_pixels {
                                    let s = src_off + px * 4;
                                    let d = dst_off + px * 4;
                                    st.pixels[d] = rgba[s + 2]; // B
                                    st.pixels[d + 1] = rgba[s + 1]; // G
                                    st.pixels[d + 2] = rgba[s]; // R
                                    st.pixels[d + 3] = rgba[s + 3]; // A
                                }
                            }
                            dirty_rects.push(DtTileRect {
                                x: tx,
                                y: ty,
                                width: tw,
                                height: th,
                            });
                        }
                        _ => {}
                    }
                }
                Ok(DtServerEvent::FrameUpdated {
                    seq,
                    timestamp_us,
                    width,
                    height,
                    scale_x100,
                    dirty_rects,
                    resized,
                })
            }
            MSG_CLIPBOARD_SERVER => {
                let mime_len = usize::from(c.u16()?);
                let mime_bytes = c.take(mime_len)?;
                let mime_type = String::from_utf8(mime_bytes.to_vec())
                    .map_err(|_| invalid("non-utf8 clipboard mime"))?;
                let data_len = c.u32()? as usize;
                let data = c.take(data_len)?.to_vec();
                Ok(DtServerEvent::Clipboard { mime_type, data })
            }
            MSG_PONG => {
                let nonce = c.u64()?;
                let guest_time_us = c.u64()?;
                Ok(DtServerEvent::Pong {
                    nonce,
                    guest_time_us,
                })
            }
            MSG_ERROR => {
                let code = c.u16()?;
                let msg_len = usize::from(c.u16()?);
                let message = String::from_utf8(c.take(msg_len)?.to_vec())
                    .map_err(|_| invalid("non-utf8 error notice"))?;
                Ok(DtServerEvent::ErrorNotice { code, message })
            }
            MSG_AUDIO_PACKET => {
                let timestamp_us = c.u64()?;
                let sample_rate = c.u32()?;
                let channels = c.u8()?;
                let codec = c.u8()?;
                let _reserved = c.u16()?;
                let data_len = c.u32()? as usize;
                let data = c.take(data_len)?.to_vec();
                Ok(DtServerEvent::AudioPacket {
                    timestamp_us,
                    sample_rate,
                    channels,
                    codec,
                    data,
                })
            }
            MSG_CURSOR_SHAPE => Ok(DtServerEvent::Ignored),
            other => Err(invalid(format!(
                "unknown server message type 0x{other:02x}"
            ))),
        }
    }

    /// Copies a tightly-packed BGRA8888 rectangle (`width * height * 4` bytes)
    /// out of the framebuffer for direct upload to an Apple Metal `MTLTexture`.
    pub fn copy_region_bgra(&self, x: u32, y: u32, width: u32, height: u32) -> Vec<u8> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if width == 0
            || height == 0
            || x.saturating_add(width) > st.width
            || y.saturating_add(height) > st.height
        {
            return Vec::new();
        }
        let row_bytes = (width as usize).saturating_mul(4);
        let fb_stride = (st.width as usize).saturating_mul(4);
        let total = row_bytes.saturating_mul(height as usize);
        let mut out = vec![0u8; total];
        for row in 0..(height as usize) {
            let src_off = ((y as usize) + row) * fb_stride + (x as usize) * 4;
            let dst_off = row * row_bytes;
            if let (Some(src), Some(dst)) = (
                st.pixels.get(src_off..src_off + row_bytes),
                out.get_mut(dst_off..dst_off + row_bytes),
            ) {
                dst.copy_from_slice(src);
            }
        }
        out
    }

    /// Encodes the current BGRA8888 framebuffer as a PNG image (used by Send Frame to Chat).
    pub fn framebuffer_png(&self) -> Result<Vec<u8>, DtDecodeError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.width == 0 || st.height == 0 || st.pixels.is_empty() {
            return Err(invalid("framebuffer is empty"));
        }
        let mut rgba = Vec::with_capacity(st.pixels.len());
        for px in st.pixels.as_chunks::<4>().0 {
            rgba.push(px[2]); // R
            rgba.push(px[1]); // G
            rgba.push(px[0]); // B
            rgba.push(px[3]); // A
        }
        let mut out = IoCursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut out,
            &rgba,
            st.width,
            st.height,
            ColorType::Rgba8,
            ImageFormat::Png,
        )
        .map_err(|e| invalid(format!("png encode failed: {e}")))?;
        Ok(out.into_inner())
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_bgra_tile(
    fb: &mut [u8],
    fb_stride: usize,
    tx: u32,
    ty: u32,
    tw: u32,
    th: u32,
    stride: u32,
    data: &[u8],
) -> Result<(), DtDecodeError> {
    let row_bytes = (tw as usize)
        .checked_mul(4)
        .ok_or_else(|| invalid("tile row overflow"))?;
    if (stride as usize) < row_bytes {
        return Err(invalid("tile stride smaller than width*4"));
    }
    let needed = (stride as usize)
        .checked_mul(th as usize)
        .ok_or_else(|| invalid("tile size overflow"))?;
    if data.len() < needed {
        return Err(invalid("raw tile data truncated"));
    }
    for row in 0..(th as usize) {
        let src_off = row * (stride as usize);
        let dst_off = ((ty as usize) + row) * fb_stride + (tx as usize) * 4;
        fb[dst_off..dst_off + row_bytes].copy_from_slice(&data[src_off..src_off + row_bytes]);
    }
    Ok(())
}

fn validate_dims(width: u32, height: u32) -> Result<(), DtDecodeError> {
    if width == 0 || height == 0 || width > MAX_DISPLAY_DIMENSION || height > MAX_DISPLAY_DIMENSION
    {
        return Err(invalid("display dimensions out of range"));
    }
    Ok(())
}

fn resize_backing(
    st: &mut DecoderState,
    width: u32,
    height: u32,
    scale_x100: u16,
) -> Result<(), DtDecodeError> {
    let total = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| invalid("framebuffer size overflow"))?;
    st.width = width;
    st.height = height;
    st.scale_x100 = scale_x100;
    st.pixels.clear();
    st.pixels.resize(total, 0);
    Ok(())
}

fn wrap_client_msg(msg_type: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DISPLAY_HEADER_SIZE + payload.len());
    out.push(msg_type);
    out.push(0);
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Encodes a `ClientHello` handshake requesting `RawBgra` at the given Retina geometry.
#[uniffi::export]
pub fn dt_encode_client_hello(width: u32, height: u32, scale_x100: u16) -> Vec<u8> {
    dt_encode_client_hello_with_options(width, height, scale_x100, 0, true)
}

/// Encodes a `ClientHello` handshake with explicit preferred tile encoding
/// (`0` = RawBgra, `1` = ZlibBgra, `2` = Jpeg, `3` = Webp) and optional audio capture.
#[uniffi::export]
pub fn dt_encode_client_hello_with_options(
    width: u32,
    height: u32,
    scale_x100: u16,
    preferred_encoding: u8,
    enable_audio: bool,
) -> Vec<u8> {
    let enc = if preferred_encoding <= 3 {
        preferred_encoding
    } else {
        0
    };
    let mut caps = CAP_RAW_BGRA | CAP_ZLIB_BGRA | CAP_JPEG | CAP_WEBP | CAP_RESIZE | CAP_CLIPBOARD;
    if enable_audio {
        caps |= CAP_AUDIO_OPUS;
    }
    let mut p = Vec::with_capacity(18);
    p.extend_from_slice(&DISPLAY_PROTO_VERSION.to_be_bytes());
    p.extend_from_slice(&width.clamp(320, MAX_DISPLAY_DIMENSION).to_be_bytes());
    p.extend_from_slice(&height.clamp(240, MAX_DISPLAY_DIMENSION).to_be_bytes());
    p.extend_from_slice(&scale_x100.clamp(100, 300).to_be_bytes());
    p.push(enc);
    p.push(0); // reserved
    p.extend_from_slice(&caps.to_be_bytes());
    wrap_client_msg(MSG_CLIENT_HELLO, &p)
}

#[uniffi::export]
pub fn dt_encode_resize(width: u32, height: u32, scale_x100: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(10);
    p.extend_from_slice(&width.clamp(320, MAX_DISPLAY_DIMENSION).to_be_bytes());
    p.extend_from_slice(&height.clamp(240, MAX_DISPLAY_DIMENSION).to_be_bytes());
    p.extend_from_slice(&scale_x100.clamp(100, 300).to_be_bytes());
    wrap_client_msg(MSG_RESIZE, &p)
}

#[uniffi::export]
pub fn dt_encode_pointer_move(x: u32, y: u32, extent_w: u32, extent_h: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(16);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&extent_w.max(1).to_be_bytes());
    p.extend_from_slice(&extent_h.max(1).to_be_bytes());
    wrap_client_msg(MSG_POINTER_MOVE, &p)
}

#[uniffi::export]
pub fn dt_encode_pointer_button(button: u32, pressed: bool) -> Vec<u8> {
    let mut p = Vec::with_capacity(5);
    p.extend_from_slice(&button.to_be_bytes());
    p.push(u8::from(pressed));
    wrap_client_msg(MSG_POINTER_BUTTON, &p)
}

#[uniffi::export]
pub fn dt_encode_pointer_scroll(vertical: bool, delta_120: i32) -> Vec<u8> {
    let mut p = Vec::with_capacity(5);
    p.push(if vertical { 0 } else { 1 });
    p.extend_from_slice(&delta_120.to_be_bytes());
    wrap_client_msg(MSG_POINTER_SCROLL, &p)
}

#[uniffi::export]
pub fn dt_encode_key_event(macos_keycode: u16, pressed: bool) -> Option<Vec<u8>> {
    let evdev = dt_macos_keycode_to_evdev(macos_keycode)?;
    let mut p = Vec::with_capacity(5);
    p.extend_from_slice(&evdev.to_be_bytes());
    p.push(u8::from(pressed));
    Some(wrap_client_msg(MSG_KEY_EVENT, &p))
}

#[uniffi::export]
pub fn dt_encode_modifiers(depressed: u32, latched: u32, locked: u32, group: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(16);
    p.extend_from_slice(&depressed.to_be_bytes());
    p.extend_from_slice(&latched.to_be_bytes());
    p.extend_from_slice(&locked.to_be_bytes());
    p.extend_from_slice(&group.to_be_bytes());
    wrap_client_msg(MSG_MODIFIERS, &p)
}

#[uniffi::export]
pub fn dt_encode_clipboard_set(mime_type: String, data: Vec<u8>) -> Vec<u8> {
    let mime_bytes = mime_type.as_bytes();
    let mime_len = u16::try_from(mime_bytes.len().min(256)).unwrap_or(256);
    let data_len = u32::try_from(data.len()).unwrap_or(0);
    let mut p = Vec::with_capacity(2 + usize::from(mime_len) + 4 + data.len());
    p.extend_from_slice(&mime_len.to_be_bytes());
    p.extend_from_slice(&mime_bytes[..usize::from(mime_len)]);
    p.extend_from_slice(&data_len.to_be_bytes());
    p.extend_from_slice(&data);
    wrap_client_msg(MSG_CLIPBOARD_CLIENT, &p)
}

#[uniffi::export]
pub fn dt_encode_request_keyframe() -> Vec<u8> {
    wrap_client_msg(MSG_REQUEST_KEYFRAME, &[])
}

#[uniffi::export]
pub fn dt_encode_ping(nonce: u64) -> Vec<u8> {
    wrap_client_msg(MSG_PING, &nonce.to_be_bytes())
}

/// Converts macOS modifier booleans into the standard XKB `depressed` bitmask.
#[uniffi::export]
pub fn dt_macos_modifiers_to_xkb(
    shift: bool,
    caps_lock: bool,
    control: bool,
    option: bool,
    command: bool,
) -> u32 {
    let mut mask = 0u32;
    if shift {
        mask |= 1 << 0; // Shift
    }
    if caps_lock {
        mask |= 1 << 1; // Lock
    }
    if control {
        mask |= 1 << 2; // Control
    }
    if option {
        mask |= 1 << 3; // Mod1 (Alt)
    }
    if command {
        mask |= 1 << 6; // Mod4 (Super)
    }
    mask
}

/// Builds the authenticated WebSocket stream URL for `/api/v1/desktops/{id}/stream`.
#[uniffi::export]
pub fn dt_stream_ws_url(base_url: String, desktop_id: String) -> Option<String> {
    let ws_base = ws_base_url(&base_url)?;
    let id = desktop_id.trim();
    if id.is_empty() {
        return None;
    }
    Some(format!("{ws_base}/api/v1/desktops/{id}/stream"))
}

/// Builds the authenticated WebSocket PTY URL for `/api/v1/desktops/{id}/pty`.
#[uniffi::export]
pub fn dt_pty_ws_url(base_url: String, desktop_id: String, cols: u16, rows: u16) -> Option<String> {
    let ws_base = ws_base_url(&base_url)?;
    let id = desktop_id.trim();
    if id.is_empty() {
        return None;
    }
    let c = cols.max(20);
    let r = rows.max(8);
    Some(format!(
        "{ws_base}/api/v1/desktops/{id}/pty?cols={c}&rows={r}"
    ))
}

/// Converts a Step Into Run terminal URL (e.g. `http://127.0.0.1:41234` or
/// `ws://127.0.0.1:41234/ws`) into its sibling `/display` binary WebSocket URL.
#[uniffi::export]
pub fn dt_step_into_run_display_ws_url(terminal_url: String) -> Option<String> {
    let ws_base = ws_base_url(&terminal_url)?;
    let trimmed = ws_base
        .split('?')
        .next()
        .unwrap_or(&ws_base)
        .trim_end_matches('/');
    let root = trimmed.strip_suffix("/ws").unwrap_or(trimmed);
    if root.is_empty() {
        return None;
    }
    Some(format!("{root}/display"))
}

fn ws_base_url(base_url: &str) -> Option<String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        Some(format!("wss://{rest}"))
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        Some(format!("ws://{rest}"))
    } else if trimmed.starts_with("wss://") || trimmed.starts_with("ws://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Maps Apple hardware `CGKeyCode` (Carbon `kVK_*`) to Linux `evdev` keycodes
/// (`<linux/input-event-codes.h>`).
#[uniffi::export]
pub fn dt_macos_keycode_to_evdev(macos_keycode: u16) -> Option<u32> {
    let code = match macos_keycode {
        // Letters (ANSI layout)
        0x00 => 30, // A -> KEY_A
        0x0B => 48, // B -> KEY_B
        0x08 => 46, // C -> KEY_C
        0x02 => 32, // D -> KEY_D
        0x0E => 18, // E -> KEY_E
        0x03 => 33, // F -> KEY_F
        0x05 => 34, // G -> KEY_G
        0x04 => 35, // H -> KEY_H
        0x22 => 23, // I -> KEY_I
        0x26 => 36, // J -> KEY_J
        0x28 => 37, // K -> KEY_K
        0x25 => 38, // L -> KEY_L
        0x2E => 50, // M -> KEY_M
        0x2D => 49, // N -> KEY_N
        0x1F => 24, // O -> KEY_O
        0x23 => 25, // P -> KEY_P
        0x0C => 16, // Q -> KEY_Q
        0x0F => 19, // R -> KEY_R
        0x01 => 31, // S -> KEY_S
        0x11 => 20, // T -> KEY_T
        0x20 => 22, // U -> KEY_U
        0x09 => 47, // V -> KEY_V
        0x0D => 17, // W -> KEY_W
        0x07 => 45, // X -> KEY_X
        0x10 => 21, // Y -> KEY_Y
        0x06 => 44, // Z -> KEY_Z

        // Number row
        0x12 => 2,  // 1
        0x13 => 3,  // 2
        0x14 => 4,  // 3
        0x15 => 5,  // 4
        0x17 => 6,  // 5
        0x16 => 7,  // 6
        0x1A => 8,  // 7
        0x1C => 9,  // 8
        0x19 => 10, // 9
        0x1D => 11, // 0

        // Punctuation & symbols
        0x1B => 12, // Minus
        0x18 => 13, // Equal
        0x21 => 26, // LeftBracket
        0x1E => 27, // RightBracket
        0x2A => 43, // Backslash
        0x29 => 39, // Semicolon
        0x27 => 40, // Quote
        0x32 => 41, // Grave
        0x2B => 51, // Comma
        0x2F => 52, // Period
        0x2C => 53, // Slash

        // Control keys
        0x24 => 28,  // Return -> KEY_ENTER
        0x30 => 15,  // Tab -> KEY_TAB
        0x31 => 57,  // Space -> KEY_SPACE
        0x33 => 14,  // Delete -> KEY_BACKSPACE
        0x35 => 1,   // Escape -> KEY_ESC
        0x75 => 111, // ForwardDelete -> KEY_DELETE
        0x73 => 102, // Home -> KEY_HOME
        0x77 => 107, // End -> KEY_END
        0x74 => 104, // PageUp -> KEY_PAGEUP
        0x79 => 109, // PageDown -> KEY_PAGEDOWN

        // Arrows
        0x7B => 105, // Left -> KEY_LEFT
        0x7C => 106, // Right -> KEY_RIGHT
        0x7D => 108, // Down -> KEY_DOWN
        0x7E => 103, // Up -> KEY_UP

        // Modifiers
        0x37 => 125, // LeftCommand -> KEY_LEFTMETA
        0x36 => 126, // RightCommand -> KEY_RIGHTMETA
        0x38 => 42,  // LeftShift -> KEY_LEFTSHIFT
        0x3C => 54,  // RightShift -> KEY_RIGHTSHIFT
        0x39 => 58,  // CapsLock -> KEY_CAPSLOCK
        0x3A => 56,  // LeftOption -> KEY_LEFTALT
        0x3D => 100, // RightOption -> KEY_RIGHTALT
        0x3B => 29,  // LeftControl -> KEY_LEFTCTRL
        0x3E => 97,  // RightControl -> KEY_RIGHTCTRL

        // Function keys
        0x7A => 59, // F1
        0x78 => 60, // F2
        0x63 => 61, // F3
        0x76 => 62, // F4
        0x60 => 63, // F5
        0x61 => 64, // F6
        0x62 => 65, // F7
        0x64 => 66, // F8
        0x65 => 67, // F9
        0x6D => 68, // F10
        0x67 => 87, // F11
        0x6F => 88, // F12
        _ => return None,
    };
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_server_envelope(msg_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(DISPLAY_HEADER_SIZE + payload.len());
        out.push(msg_type);
        out.push(0);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn decoder_handles_hello_dirty_tiles_and_region_copy() {
        let dec = DtDesktopDecoder::new();

        // 1. ServerHello (4x4 @ 2x)
        let mut hello = Vec::new();
        hello.extend_from_slice(&1u16.to_be_bytes());
        hello.extend_from_slice(&4u32.to_be_bytes());
        hello.extend_from_slice(&4u32.to_be_bytes());
        hello.extend_from_slice(&200u16.to_be_bytes());
        hello.push(0); // BGRA
        hello.push(0);
        hello.extend_from_slice(&CAP_RAW_BGRA.to_be_bytes());
        let ev = dec
            .apply_server_frame(build_server_envelope(MSG_SERVER_HELLO, &hello))
            .unwrap();
        assert_eq!(
            ev,
            DtServerEvent::ServerHello {
                proto_version: 1,
                width: 4,
                height: 4,
                scale_x100: 200,
                capabilities: CAP_RAW_BGRA,
            }
        );

        // 2. FrameTiles: 2x2 tile at (1, 1)
        let mut ft = Vec::new();
        ft.extend_from_slice(&7u64.to_be_bytes()); // seq
        ft.extend_from_slice(&999u64.to_be_bytes()); // ts
        ft.extend_from_slice(&4u32.to_be_bytes()); // width
        ft.extend_from_slice(&4u32.to_be_bytes()); // height
        ft.extend_from_slice(&200u16.to_be_bytes()); // scale
        ft.extend_from_slice(&1u16.to_be_bytes()); // 1 tile
        ft.extend_from_slice(&1u32.to_be_bytes()); // x
        ft.extend_from_slice(&1u32.to_be_bytes()); // y
        ft.extend_from_slice(&2u32.to_be_bytes()); // tw
        ft.extend_from_slice(&2u32.to_be_bytes()); // th
        ft.extend_from_slice(&8u32.to_be_bytes()); // stride
        ft.push(0); // RawBgra
        ft.push(0);
        ft.extend_from_slice(&0u16.to_be_bytes());
        let tile_pixels: Vec<u8> = vec![
            0x10, 0x20, 0x30, 0xFF, 0x40, 0x50, 0x60, 0xFF, // row 0
            0x70, 0x80, 0x90, 0xFF, 0xA0, 0xB0, 0xC0, 0xFF, // row 1
        ];
        ft.extend_from_slice(&(tile_pixels.len() as u32).to_be_bytes());
        ft.extend_from_slice(&tile_pixels);

        let ev = dec
            .apply_server_frame(build_server_envelope(MSG_FRAME_TILES, &ft))
            .unwrap();
        assert_eq!(
            ev,
            DtServerEvent::FrameUpdated {
                seq: 7,
                timestamp_us: 999,
                width: 4,
                height: 4,
                scale_x100: 200,
                dirty_rects: vec![DtTileRect {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 2,
                }],
                resized: false,
            }
        );

        let copied = dec.copy_region_bgra(1, 1, 2, 2);
        assert_eq!(copied, tile_pixels);
    }

    #[test]
    fn keymap_modifiers_and_ws_url() {
        assert_eq!(dt_macos_keycode_to_evdev(0x00), Some(30)); // A
        assert_eq!(dt_macos_keycode_to_evdev(0x24), Some(28)); // Return
        assert_eq!(dt_macos_keycode_to_evdev(0x35), Some(1)); // Escape
        assert_eq!(dt_macos_keycode_to_evdev(0xFFFF), None);

        let xkb = dt_macos_modifiers_to_xkb(true, false, true, false, true);
        assert_eq!(xkb, (1 << 0) | (1 << 2) | (1 << 6));

        assert_eq!(
            dt_stream_ws_url("http://127.0.0.1:8000/".into(), "dt-1".into()),
            Some("ws://127.0.0.1:8000/api/v1/desktops/dt-1/stream".into())
        );
        assert_eq!(
            dt_stream_ws_url("https://vesper.tail.ts.net".into(), "dt-2".into()),
            Some("wss://vesper.tail.ts.net/api/v1/desktops/dt-2/stream".into())
        );
        assert_eq!(
            dt_pty_ws_url("http://127.0.0.1:8000/".into(), "dt-1".into(), 120, 36),
            Some("ws://127.0.0.1:8000/api/v1/desktops/dt-1/pty?cols=120&rows=36".into())
        );

        let ping = dt_encode_ping(42);
        assert_eq!(ping[0], MSG_PING);
        assert_eq!(u32::from_be_bytes([ping[2], ping[3], ping[4], ping[5]]), 8);

        assert_eq!(
            dt_step_into_run_display_ws_url("http://127.0.0.1:49100".into()),
            Some("ws://127.0.0.1:49100/display".into())
        );
        assert_eq!(
            dt_step_into_run_display_ws_url("wss://host.ts.net:49100/ws?cols=120".into()),
            Some("wss://host.ts.net:49100/display".into())
        );

        let hello_wan = dt_encode_client_hello_with_options(1920, 1080, 200, 2, true);
        assert_eq!(hello_wan[0], MSG_CLIENT_HELLO);
        assert_eq!(hello_wan[DISPLAY_HEADER_SIZE + 12], 2); // Jpeg
    }

    #[test]
    fn decodes_zlib_jpeg_webp_audio_and_exports_png() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;

        let dec = DtDesktopDecoder::new();
        let bgra = vec![
            0x20, 0x40, 0x80, 0xFF, 0x20, 0x40, 0x80, 0xFF, // row 0
            0x10, 0x30, 0x90, 0xFF, 0x10, 0x30, 0x90, 0xFF, // row 1
        ];
        // ZlibBgra tile
        let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
        z.write_all(&bgra).unwrap();
        let zbytes = z.finish().unwrap();

        let make_frame = |enc: u8, stride: u32, payload: &[u8]| {
            let mut ft = Vec::new();
            ft.extend_from_slice(&1u64.to_be_bytes());
            ft.extend_from_slice(&100u64.to_be_bytes());
            ft.extend_from_slice(&2u32.to_be_bytes());
            ft.extend_from_slice(&2u32.to_be_bytes());
            ft.extend_from_slice(&100u16.to_be_bytes());
            ft.extend_from_slice(&1u16.to_be_bytes());
            ft.extend_from_slice(&0u32.to_be_bytes());
            ft.extend_from_slice(&0u32.to_be_bytes());
            ft.extend_from_slice(&2u32.to_be_bytes());
            ft.extend_from_slice(&2u32.to_be_bytes());
            ft.extend_from_slice(&stride.to_be_bytes());
            ft.push(enc);
            ft.push(0);
            ft.extend_from_slice(&0u16.to_be_bytes());
            ft.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            ft.extend_from_slice(payload);
            build_server_envelope(MSG_FRAME_TILES, &ft)
        };

        dec.apply_server_frame(make_frame(1, 8, &zbytes)).unwrap();
        assert_eq!(dec.copy_region_bgra(0, 0, 2, 2), bgra);

        let png = dec.framebuffer_png().unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

        // JPEG tile
        let rgb = vec![
            0x80, 0x40, 0x20, 0x80, 0x40, 0x20, 0x90, 0x30, 0x10, 0x90, 0x30, 0x10,
        ];
        let mut jpg_buf = IoCursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut jpg_buf,
            &rgb,
            2,
            2,
            ColorType::Rgb8,
            ImageFormat::Jpeg,
        )
        .unwrap();
        dec.apply_server_frame(make_frame(2, 0, &jpg_buf.into_inner()))
            .unwrap();

        // WebP tile
        let rgba = vec![
            0x80, 0x40, 0x20, 0xFF, 0x80, 0x40, 0x20, 0xFF, 0x90, 0x30, 0x10, 0xFF, 0x90, 0x30,
            0x10, 0xFF,
        ];
        let mut webp_buf = IoCursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut webp_buf,
            &rgba,
            2,
            2,
            ColorType::Rgba8,
            ImageFormat::WebP,
        )
        .unwrap();
        dec.apply_server_frame(make_frame(3, 0, &webp_buf.into_inner()))
            .unwrap();

        // Audio packet
        let mut ap = Vec::new();
        ap.extend_from_slice(&555u64.to_be_bytes());
        ap.extend_from_slice(&48_000u32.to_be_bytes());
        ap.push(2); // stereo
        ap.push(1); // PCM S16LE
        ap.extend_from_slice(&0u16.to_be_bytes());
        ap.extend_from_slice(&4u32.to_be_bytes());
        ap.extend_from_slice(&[1, 2, 3, 4]);
        let ev = dec
            .apply_server_frame(build_server_envelope(MSG_AUDIO_PACKET, &ap))
            .unwrap();
        assert_eq!(
            ev,
            DtServerEvent::AudioPacket {
                timestamp_us: 555,
                sample_rate: 48_000,
                channels: 2,
                codec: 1,
                data: vec![1, 2, 3, 4],
            }
        );
    }
}
