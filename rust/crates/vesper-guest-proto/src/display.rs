//! Binary wire protocol for graphical microVM display streaming on
//! [`crate::PORT_DISPLAY`] (`AF_VSOCK` port 2001).
//!
//! The same framing is carried verbatim over `/api/desktops/{id}/stream`
//! WebSocket binary messages in the runner bridge, so the host can forward
//! guest frames without re-encoding.
//!
//! # Envelope layout
//!
//! ```text
//! +------------+----------+--------------------+----------------------+
//! | msg_type 1 | flags 1  | payload_len 4 (BE) | payload_len bytes    |
//! +------------+----------+--------------------+----------------------+
//! ```
//!
//! All multi-byte integers are big-endian. Server-to-client message tags live
//! in `0x01..=0x7F`; client-to-server tags live in `0x81..=0xFF`.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use crate::error::{Error, Result};
use crate::proto::read_full;

/// Current display wire protocol version negotiated in `ClientHello` / `ServerHello`.
pub const DISPLAY_PROTO_VERSION: u16 = 1;

/// Fixed 6-byte binary header: `[msg_type u8][flags u8][payload_len u32 BE]`.
pub const DISPLAY_HEADER_SIZE: usize = 6;

/// Upper bound on a single display message payload (32 MiB — holds an
/// uncompressed 2× Retina keyframe with headroom while bounding memory).
pub const MAX_DISPLAY_FRAME_SIZE: usize = 32 << 20;

/// Maximum pixel dimension accepted in any geometry/tile field.
pub const MAX_DISPLAY_DIMENSION: u32 = 8192;

/// Maximum dirty tiles in a single [`FrameTiles`] message.
pub const MAX_TILES_PER_FRAME: usize = 1024;

/// Maximum clipboard payload size (8 MiB).
pub const MAX_CLIPBOARD_BYTES: usize = 8 << 20;

/// Maximum MIME type string length in clipboard messages.
pub const MAX_MIME_LEN: usize = 256;

/// Maximum error notice text length.
pub const MAX_ERROR_MESSAGE_LEN: usize = 4096;

/// Capability flags negotiated in `ClientHello` / `ServerHello`.
pub const CAP_RAW_BGRA: u32 = 1 << 0;
pub const CAP_ZLIB_BGRA: u32 = 1 << 1;
pub const CAP_JPEG: u32 = 1 << 2;
pub const CAP_WEBP: u32 = 1 << 3;
pub const CAP_RESIZE: u32 = 1 << 4;
pub const CAP_CLIPBOARD: u32 = 1 << 5;
pub const CAP_AUDIO_OPUS: u32 = 1 << 6;
pub const CAP_CURSOR_SHAPE: u32 = 1 << 7;

// Server -> Client message types.
pub const MSG_SERVER_HELLO: u8 = 0x01;
pub const MSG_FRAME_TILES: u8 = 0x02;
pub const MSG_CLIPBOARD_SERVER: u8 = 0x03;
pub const MSG_CURSOR_SHAPE: u8 = 0x04;
pub const MSG_AUDIO_PACKET: u8 = 0x05;
pub const MSG_PONG: u8 = 0x06;
pub const MSG_ERROR: u8 = 0x07;

// Client -> Server message types.
pub const MSG_CLIENT_HELLO: u8 = 0x81;
pub const MSG_RESIZE: u8 = 0x82;
pub const MSG_POINTER_MOVE: u8 = 0x83;
pub const MSG_POINTER_BUTTON: u8 = 0x84;
pub const MSG_POINTER_SCROLL: u8 = 0x85;
pub const MSG_KEY_EVENT: u8 = 0x86;
pub const MSG_MODIFIERS: u8 = 0x87;
pub const MSG_CLIPBOARD_CLIENT: u8 = 0x88;
pub const MSG_REQUEST_KEYFRAME: u8 = 0x89;
pub const MSG_PING: u8 = 0x8A;

/// Native pixel layout of uncompressed frame tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PixelFormat {
    /// 32-bit BGRA (little-endian ARGB8888, matches Apple Metal `MTLPixelFormat.bgra8Unorm`).
    Bgra8888 = 0,
    /// 32-bit RGBA.
    Rgba8888 = 1,
}

impl PixelFormat {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Bgra8888),
            1 => Ok(Self::Rgba8888),
            _ => Err(Error::DisplayInvalidMessage("unknown pixel format")),
        }
    }
}

/// Wire encoding of an individual dirty-rectangle tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TileEncoding {
    /// Uncompressed pixels in the negotiated [`PixelFormat`] (default over local `vsock`).
    RawBgra = 0,
    /// Deflate/zlib-compressed BGRA scanlines.
    ZlibBgra = 1,
    /// JPEG-encoded tile for remote/WAN streaming.
    Jpeg = 2,
    /// WebP-encoded tile for remote/WAN streaming.
    Webp = 3,
}

impl TileEncoding {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::RawBgra),
            1 => Ok(Self::ZlibBgra),
            2 => Ok(Self::Jpeg),
            3 => Ok(Self::Webp),
            _ => Err(Error::DisplayInvalidMessage("unknown tile encoding")),
        }
    }
}

/// Pointer scroll axis matching Wayland `wl_pointer::axis`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ScrollAxis {
    Vertical = 0,
    Horizontal = 1,
}

impl ScrollAxis {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Vertical),
            1 => Ok(Self::Horizontal),
            _ => Err(Error::DisplayInvalidMessage("unknown scroll axis")),
        }
    }
}

/// Audio payload codec for `AudioPacket` frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AudioCodec {
    Opus = 0,
    PcmS16Le = 1,
}

impl AudioCodec {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Opus),
            1 => Ok(Self::PcmS16Le),
            _ => Err(Error::DisplayInvalidMessage("unknown audio codec")),
        }
    }
}

/// One damaged rectangle within a captured frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Row stride in bytes for raw/zlib encodings; `0` for self-describing codecs (JPEG/WebP).
    pub stride: u32,
    pub encoding: TileEncoding,
    pub data: Bytes,
}

/// One frame update consisting of one or more dirty tiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameTiles {
    pub seq: u64,
    pub timestamp_us: u64,
    pub width: u32,
    pub height: u32,
    pub scale_x100: u16,
    pub tiles: Vec<Tile>,
}

/// Messages sent from the guest display daemon to the host viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayServerMsg {
    ServerHello {
        proto_version: u16,
        width: u32,
        height: u32,
        scale_x100: u16,
        pixel_format: PixelFormat,
        capabilities: u32,
    },
    FrameTiles(FrameTiles),
    ClipboardData {
        mime_type: String,
        data: Bytes,
    },
    CursorShape {
        hotspot_x: i32,
        hotspot_y: i32,
        width: u32,
        height: u32,
        bgra: Bytes,
    },
    AudioPacket {
        timestamp_us: u64,
        sample_rate: u32,
        channels: u8,
        codec: AudioCodec,
        data: Bytes,
    },
    Pong {
        nonce: u64,
        guest_time_us: u64,
    },
    ErrorNotice {
        code: u16,
        message: String,
    },
}

/// Messages sent from the host viewer to the guest display daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayClientMsg {
    ClientHello {
        proto_version: u16,
        width: u32,
        height: u32,
        scale_x100: u16,
        preferred_encoding: TileEncoding,
        capabilities: u32,
    },
    Resize {
        width: u32,
        height: u32,
        scale_x100: u16,
    },
    PointerMove {
        x: u32,
        y: u32,
        extent_w: u32,
        extent_h: u32,
    },
    PointerButton {
        /// Linux evdev button code (e.g. `0x110` = `BTN_LEFT`).
        button: u32,
        pressed: bool,
    },
    PointerScroll {
        axis: ScrollAxis,
        /// Wayland `axis_value120` units (`120` = one discrete wheel detent).
        delta_120: i32,
    },
    KeyEvent {
        /// Linux evdev keycode.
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
    Ping {
        nonce: u64,
    },
}

fn validate_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 || width > MAX_DISPLAY_DIMENSION || height > MAX_DISPLAY_DIMENSION
    {
        return Err(Error::DisplayInvalidMessage(
            "display dimensions out of range",
        ));
    }
    Ok(())
}

fn validate_tile(tile: &Tile, frame_w: u32, frame_h: u32) -> Result<()> {
    if tile.width == 0 || tile.height == 0 {
        return Err(Error::DisplayInvalidMessage("empty tile"));
    }
    let end_x = tile
        .x
        .checked_add(tile.width)
        .ok_or(Error::DisplayInvalidMessage("tile x overflow"))?;
    let end_y = tile
        .y
        .checked_add(tile.height)
        .ok_or(Error::DisplayInvalidMessage("tile y overflow"))?;
    if end_x > frame_w || end_y > frame_h {
        return Err(Error::DisplayInvalidMessage("tile exceeds frame bounds"));
    }
    if tile.encoding == TileEncoding::RawBgra {
        let min_stride = tile
            .width
            .checked_mul(4)
            .ok_or(Error::DisplayInvalidMessage("tile stride overflow"))?;
        if tile.stride < min_stride {
            return Err(Error::DisplayInvalidMessage("raw tile stride too small"));
        }
        let expected = usize::try_from(tile.stride)
            .ok()
            .and_then(|s| {
                usize::try_from(tile.height)
                    .ok()
                    .and_then(|h| s.checked_mul(h))
            })
            .ok_or(Error::DisplayInvalidMessage("raw tile size overflow"))?;
        if tile.data.len() != expected {
            return Err(Error::DisplayInvalidMessage(
                "raw tile byte length mismatch",
            ));
        }
    }
    Ok(())
}

fn wrap_envelope(msg_type: u8, flags: u8, payload: &[u8]) -> Result<Bytes> {
    if payload.len() > MAX_DISPLAY_FRAME_SIZE {
        return Err(Error::DisplayFrameTooLarge {
            len: payload.len(),
            max: MAX_DISPLAY_FRAME_SIZE,
        });
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| Error::DisplayFrameTooLarge {
        len: payload.len(),
        max: MAX_DISPLAY_FRAME_SIZE,
    })?;
    let mut out = BytesMut::with_capacity(DISPLAY_HEADER_SIZE + payload.len());
    out.put_u8(msg_type);
    out.put_u8(flags);
    out.put_u32(len_u32);
    out.put_slice(payload);
    Ok(out.freeze())
}

/// Encodes a [`DisplayServerMsg`] into a framed binary envelope (6-byte header + payload).
pub fn encode_server_msg(msg: &DisplayServerMsg) -> Result<Bytes> {
    let mut payload = BytesMut::new();
    let msg_type = match msg {
        DisplayServerMsg::ServerHello {
            proto_version,
            width,
            height,
            scale_x100,
            pixel_format,
            capabilities,
        } => {
            validate_dimensions(*width, *height)?;
            payload.put_u16(*proto_version);
            payload.put_u32(*width);
            payload.put_u32(*height);
            payload.put_u16(*scale_x100);
            payload.put_u8(*pixel_format as u8);
            payload.put_u8(0); // reserved
            payload.put_u32(*capabilities);
            MSG_SERVER_HELLO
        }
        DisplayServerMsg::FrameTiles(ft) => {
            validate_dimensions(ft.width, ft.height)?;
            if ft.tiles.len() > MAX_TILES_PER_FRAME {
                return Err(Error::DisplayInvalidMessage("too many tiles in frame"));
            }
            for tile in &ft.tiles {
                validate_tile(tile, ft.width, ft.height)?;
            }
            let tile_count = u16::try_from(ft.tiles.len())
                .map_err(|_| Error::DisplayInvalidMessage("too many tiles in frame"))?;
            payload.put_u64(ft.seq);
            payload.put_u64(ft.timestamp_us);
            payload.put_u32(ft.width);
            payload.put_u32(ft.height);
            payload.put_u16(ft.scale_x100);
            payload.put_u16(tile_count);
            for tile in &ft.tiles {
                let data_len =
                    u32::try_from(tile.data.len()).map_err(|_| Error::DisplayFrameTooLarge {
                        len: tile.data.len(),
                        max: MAX_DISPLAY_FRAME_SIZE,
                    })?;
                payload.put_u32(tile.x);
                payload.put_u32(tile.y);
                payload.put_u32(tile.width);
                payload.put_u32(tile.height);
                payload.put_u32(tile.stride);
                payload.put_u8(tile.encoding as u8);
                payload.put_u8(0); // reserved
                payload.put_u16(0); // reserved
                payload.put_u32(data_len);
                payload.put_slice(&tile.data);
            }
            MSG_FRAME_TILES
        }
        DisplayServerMsg::ClipboardData { mime_type, data } => {
            encode_clipboard_payload(&mut payload, mime_type, data)?;
            MSG_CLIPBOARD_SERVER
        }
        DisplayServerMsg::CursorShape {
            hotspot_x,
            hotspot_y,
            width,
            height,
            bgra,
        } => {
            if *width > 512 || *height > 512 {
                return Err(Error::DisplayInvalidMessage("cursor dimensions too large"));
            }
            let expected = (*width as usize)
                .checked_mul(*height as usize)
                .and_then(|n| n.checked_mul(4))
                .ok_or(Error::DisplayInvalidMessage("cursor size overflow"))?;
            if bgra.len() != expected {
                return Err(Error::DisplayInvalidMessage("cursor byte length mismatch"));
            }
            let data_len = u32::try_from(bgra.len())
                .map_err(|_| Error::DisplayInvalidMessage("cursor size overflow"))?;
            payload.put_i32(*hotspot_x);
            payload.put_i32(*hotspot_y);
            payload.put_u32(*width);
            payload.put_u32(*height);
            payload.put_u32(data_len);
            payload.put_slice(bgra);
            MSG_CURSOR_SHAPE
        }
        DisplayServerMsg::AudioPacket {
            timestamp_us,
            sample_rate,
            channels,
            codec,
            data,
        } => {
            let data_len = u32::try_from(data.len()).map_err(|_| Error::DisplayFrameTooLarge {
                len: data.len(),
                max: MAX_DISPLAY_FRAME_SIZE,
            })?;
            payload.put_u64(*timestamp_us);
            payload.put_u32(*sample_rate);
            payload.put_u8(*channels);
            payload.put_u8(*codec as u8);
            payload.put_u16(0); // reserved
            payload.put_u32(data_len);
            payload.put_slice(data);
            MSG_AUDIO_PACKET
        }
        DisplayServerMsg::Pong {
            nonce,
            guest_time_us,
        } => {
            payload.put_u64(*nonce);
            payload.put_u64(*guest_time_us);
            MSG_PONG
        }
        DisplayServerMsg::ErrorNotice { code, message } => {
            let bytes = message.as_bytes();
            if bytes.len() > MAX_ERROR_MESSAGE_LEN {
                return Err(Error::DisplayInvalidMessage("error message too long"));
            }
            let msg_len = u16::try_from(bytes.len())
                .map_err(|_| Error::DisplayInvalidMessage("error message too long"))?;
            payload.put_u16(*code);
            payload.put_u16(msg_len);
            payload.put_slice(bytes);
            MSG_ERROR
        }
    };
    wrap_envelope(msg_type, 0, &payload)
}

/// Encodes a [`DisplayClientMsg`] into a framed binary envelope (6-byte header + payload).
pub fn encode_client_msg(msg: &DisplayClientMsg) -> Result<Bytes> {
    let mut payload = BytesMut::new();
    let msg_type = match msg {
        DisplayClientMsg::ClientHello {
            proto_version,
            width,
            height,
            scale_x100,
            preferred_encoding,
            capabilities,
        } => {
            validate_dimensions(*width, *height)?;
            payload.put_u16(*proto_version);
            payload.put_u32(*width);
            payload.put_u32(*height);
            payload.put_u16(*scale_x100);
            payload.put_u8(*preferred_encoding as u8);
            payload.put_u8(0); // reserved
            payload.put_u32(*capabilities);
            MSG_CLIENT_HELLO
        }
        DisplayClientMsg::Resize {
            width,
            height,
            scale_x100,
        } => {
            validate_dimensions(*width, *height)?;
            payload.put_u32(*width);
            payload.put_u32(*height);
            payload.put_u16(*scale_x100);
            MSG_RESIZE
        }
        DisplayClientMsg::PointerMove {
            x,
            y,
            extent_w,
            extent_h,
        } => {
            if *extent_w == 0 || *extent_h == 0 {
                return Err(Error::DisplayInvalidMessage("zero pointer extent"));
            }
            payload.put_u32(*x);
            payload.put_u32(*y);
            payload.put_u32(*extent_w);
            payload.put_u32(*extent_h);
            MSG_POINTER_MOVE
        }
        DisplayClientMsg::PointerButton { button, pressed } => {
            payload.put_u32(*button);
            payload.put_u8(u8::from(*pressed));
            MSG_POINTER_BUTTON
        }
        DisplayClientMsg::PointerScroll { axis, delta_120 } => {
            payload.put_u8(*axis as u8);
            payload.put_i32(*delta_120);
            MSG_POINTER_SCROLL
        }
        DisplayClientMsg::KeyEvent {
            evdev_keycode,
            pressed,
        } => {
            payload.put_u32(*evdev_keycode);
            payload.put_u8(u8::from(*pressed));
            MSG_KEY_EVENT
        }
        DisplayClientMsg::Modifiers {
            depressed,
            latched,
            locked,
            group,
        } => {
            payload.put_u32(*depressed);
            payload.put_u32(*latched);
            payload.put_u32(*locked);
            payload.put_u32(*group);
            MSG_MODIFIERS
        }
        DisplayClientMsg::ClipboardSet { mime_type, data } => {
            encode_clipboard_payload(&mut payload, mime_type, data)?;
            MSG_CLIPBOARD_CLIENT
        }
        DisplayClientMsg::RequestKeyframe => MSG_REQUEST_KEYFRAME,
        DisplayClientMsg::Ping { nonce } => {
            payload.put_u64(*nonce);
            MSG_PING
        }
    };
    wrap_envelope(msg_type, 0, &payload)
}

fn encode_clipboard_payload(dst: &mut BytesMut, mime_type: &str, data: &[u8]) -> Result<()> {
    let mime_bytes = mime_type.as_bytes();
    if mime_bytes.is_empty() || mime_bytes.len() > MAX_MIME_LEN {
        return Err(Error::DisplayInvalidMessage("invalid clipboard mime type"));
    }
    if data.len() > MAX_CLIPBOARD_BYTES {
        return Err(Error::DisplayFrameTooLarge {
            len: data.len(),
            max: MAX_CLIPBOARD_BYTES,
        });
    }
    let mime_len = u16::try_from(mime_bytes.len())
        .map_err(|_| Error::DisplayInvalidMessage("invalid clipboard mime type"))?;
    let data_len = u32::try_from(data.len()).map_err(|_| Error::DisplayFrameTooLarge {
        len: data.len(),
        max: MAX_CLIPBOARD_BYTES,
    })?;
    dst.put_u16(mime_len);
    dst.put_slice(mime_bytes);
    dst.put_u32(data_len);
    dst.put_slice(data);
    Ok(())
}

fn take_u8(buf: &mut Bytes) -> Result<u8> {
    if buf.remaining() < 1 {
        return Err(Error::DisplayInvalidMessage("truncated u8"));
    }
    Ok(buf.get_u8())
}

fn take_u16(buf: &mut Bytes) -> Result<u16> {
    if buf.remaining() < 2 {
        return Err(Error::DisplayInvalidMessage("truncated u16"));
    }
    Ok(buf.get_u16())
}

fn take_u32(buf: &mut Bytes) -> Result<u32> {
    if buf.remaining() < 4 {
        return Err(Error::DisplayInvalidMessage("truncated u32"));
    }
    Ok(buf.get_u32())
}

fn take_i32(buf: &mut Bytes) -> Result<i32> {
    if buf.remaining() < 4 {
        return Err(Error::DisplayInvalidMessage("truncated i32"));
    }
    Ok(buf.get_i32())
}

fn take_u64(buf: &mut Bytes) -> Result<u64> {
    if buf.remaining() < 8 {
        return Err(Error::DisplayInvalidMessage("truncated u64"));
    }
    Ok(buf.get_u64())
}

fn take_bytes(buf: &mut Bytes, len: usize) -> Result<Bytes> {
    if buf.remaining() < len {
        return Err(Error::DisplayInvalidMessage("truncated byte slice"));
    }
    Ok(buf.split_to(len))
}

fn ensure_consumed(buf: &Bytes) -> Result<()> {
    if buf.has_remaining() {
        return Err(Error::DisplayInvalidMessage("trailing payload bytes"));
    }
    Ok(())
}

fn decode_clipboard_payload(buf: &mut Bytes) -> Result<(String, Bytes)> {
    let mime_len = usize::from(take_u16(buf)?);
    if mime_len == 0 || mime_len > MAX_MIME_LEN {
        return Err(Error::DisplayInvalidMessage("invalid clipboard mime type"));
    }
    let mime_raw = take_bytes(buf, mime_len)?;
    let mime_type = String::from_utf8(mime_raw.to_vec())
        .map_err(|_| Error::DisplayInvalidMessage("non-utf8 clipboard mime type"))?;
    let data_len = take_u32(buf)? as usize;
    if data_len > MAX_CLIPBOARD_BYTES {
        return Err(Error::DisplayFrameTooLarge {
            len: data_len,
            max: MAX_CLIPBOARD_BYTES,
        });
    }
    let data = take_bytes(buf, data_len)?;
    ensure_consumed(buf)?;
    Ok((mime_type, data))
}

/// Decodes a framed [`DisplayServerMsg`] (6-byte header + payload).
pub fn decode_server_msg(mut raw: Bytes) -> Result<DisplayServerMsg> {
    if raw.len() < DISPLAY_HEADER_SIZE {
        return Err(Error::DisplayInvalidMessage("truncated header"));
    }
    let msg_type = raw.get_u8();
    let _flags = raw.get_u8();
    let payload_len = raw.get_u32() as usize;
    if payload_len > MAX_DISPLAY_FRAME_SIZE {
        return Err(Error::DisplayFrameTooLarge {
            len: payload_len,
            max: MAX_DISPLAY_FRAME_SIZE,
        });
    }
    if raw.len() != payload_len {
        return Err(Error::DisplayInvalidMessage("envelope length mismatch"));
    }
    decode_server_payload(msg_type, raw)
}

/// Decodes a [`DisplayServerMsg`] whose header was already read from a stream.
pub fn decode_server_payload(msg_type: u8, mut buf: Bytes) -> Result<DisplayServerMsg> {
    match msg_type {
        MSG_SERVER_HELLO => {
            let proto_version = take_u16(&mut buf)?;
            let width = take_u32(&mut buf)?;
            let height = take_u32(&mut buf)?;
            validate_dimensions(width, height)?;
            let scale_x100 = take_u16(&mut buf)?;
            let pixel_format = PixelFormat::from_u8(take_u8(&mut buf)?)?;
            let _reserved = take_u8(&mut buf)?;
            let capabilities = take_u32(&mut buf)?;
            ensure_consumed(&buf)?;
            Ok(DisplayServerMsg::ServerHello {
                proto_version,
                width,
                height,
                scale_x100,
                pixel_format,
                capabilities,
            })
        }
        MSG_FRAME_TILES => {
            let seq = take_u64(&mut buf)?;
            let timestamp_us = take_u64(&mut buf)?;
            let width = take_u32(&mut buf)?;
            let height = take_u32(&mut buf)?;
            validate_dimensions(width, height)?;
            let scale_x100 = take_u16(&mut buf)?;
            let tile_count = usize::from(take_u16(&mut buf)?);
            if tile_count > MAX_TILES_PER_FRAME {
                return Err(Error::DisplayInvalidMessage("too many tiles in frame"));
            }
            let mut tiles = Vec::with_capacity(tile_count);
            for _ in 0..tile_count {
                let x = take_u32(&mut buf)?;
                let y = take_u32(&mut buf)?;
                let tw = take_u32(&mut buf)?;
                let th = take_u32(&mut buf)?;
                let stride = take_u32(&mut buf)?;
                let encoding = TileEncoding::from_u8(take_u8(&mut buf)?)?;
                let _r0 = take_u8(&mut buf)?;
                let _r1 = take_u16(&mut buf)?;
                let data_len = take_u32(&mut buf)? as usize;
                let data = take_bytes(&mut buf, data_len)?;
                let tile = Tile {
                    x,
                    y,
                    width: tw,
                    height: th,
                    stride,
                    encoding,
                    data,
                };
                validate_tile(&tile, width, height)?;
                tiles.push(tile);
            }
            ensure_consumed(&buf)?;
            Ok(DisplayServerMsg::FrameTiles(FrameTiles {
                seq,
                timestamp_us,
                width,
                height,
                scale_x100,
                tiles,
            }))
        }
        MSG_CLIPBOARD_SERVER => {
            let (mime_type, data) = decode_clipboard_payload(&mut buf)?;
            Ok(DisplayServerMsg::ClipboardData { mime_type, data })
        }
        MSG_CURSOR_SHAPE => {
            let hotspot_x = take_i32(&mut buf)?;
            let hotspot_y = take_i32(&mut buf)?;
            let width = take_u32(&mut buf)?;
            let height = take_u32(&mut buf)?;
            if width > 512 || height > 512 {
                return Err(Error::DisplayInvalidMessage("cursor dimensions too large"));
            }
            let data_len = take_u32(&mut buf)? as usize;
            let expected = (width as usize)
                .checked_mul(height as usize)
                .and_then(|n| n.checked_mul(4))
                .ok_or(Error::DisplayInvalidMessage("cursor size overflow"))?;
            if data_len != expected {
                return Err(Error::DisplayInvalidMessage("cursor byte length mismatch"));
            }
            let bgra = take_bytes(&mut buf, data_len)?;
            ensure_consumed(&buf)?;
            Ok(DisplayServerMsg::CursorShape {
                hotspot_x,
                hotspot_y,
                width,
                height,
                bgra,
            })
        }
        MSG_AUDIO_PACKET => {
            let timestamp_us = take_u64(&mut buf)?;
            let sample_rate = take_u32(&mut buf)?;
            let channels = take_u8(&mut buf)?;
            let codec = AudioCodec::from_u8(take_u8(&mut buf)?)?;
            let _reserved = take_u16(&mut buf)?;
            let data_len = take_u32(&mut buf)? as usize;
            let data = take_bytes(&mut buf, data_len)?;
            ensure_consumed(&buf)?;
            Ok(DisplayServerMsg::AudioPacket {
                timestamp_us,
                sample_rate,
                channels,
                codec,
                data,
            })
        }
        MSG_PONG => {
            let nonce = take_u64(&mut buf)?;
            let guest_time_us = take_u64(&mut buf)?;
            ensure_consumed(&buf)?;
            Ok(DisplayServerMsg::Pong {
                nonce,
                guest_time_us,
            })
        }
        MSG_ERROR => {
            let code = take_u16(&mut buf)?;
            let msg_len = usize::from(take_u16(&mut buf)?);
            if msg_len > MAX_ERROR_MESSAGE_LEN {
                return Err(Error::DisplayInvalidMessage("error message too long"));
            }
            let raw_msg = take_bytes(&mut buf, msg_len)?;
            let message = String::from_utf8(raw_msg.to_vec())
                .map_err(|_| Error::DisplayInvalidMessage("non-utf8 error message"))?;
            ensure_consumed(&buf)?;
            Ok(DisplayServerMsg::ErrorNotice { code, message })
        }
        other => Err(Error::DisplayUnknownMsgType(other)),
    }
}

/// Decodes a framed [`DisplayClientMsg`] (6-byte header + payload).
pub fn decode_client_msg(mut raw: Bytes) -> Result<DisplayClientMsg> {
    if raw.len() < DISPLAY_HEADER_SIZE {
        return Err(Error::DisplayInvalidMessage("truncated header"));
    }
    let msg_type = raw.get_u8();
    let _flags = raw.get_u8();
    let payload_len = raw.get_u32() as usize;
    if payload_len > MAX_DISPLAY_FRAME_SIZE {
        return Err(Error::DisplayFrameTooLarge {
            len: payload_len,
            max: MAX_DISPLAY_FRAME_SIZE,
        });
    }
    if raw.len() != payload_len {
        return Err(Error::DisplayInvalidMessage("envelope length mismatch"));
    }
    decode_client_payload(msg_type, raw)
}

/// Decodes a [`DisplayClientMsg`] whose header was already read from a stream.
pub fn decode_client_payload(msg_type: u8, mut buf: Bytes) -> Result<DisplayClientMsg> {
    match msg_type {
        MSG_CLIENT_HELLO => {
            let proto_version = take_u16(&mut buf)?;
            let width = take_u32(&mut buf)?;
            let height = take_u32(&mut buf)?;
            validate_dimensions(width, height)?;
            let scale_x100 = take_u16(&mut buf)?;
            let preferred_encoding = TileEncoding::from_u8(take_u8(&mut buf)?)?;
            let _reserved = take_u8(&mut buf)?;
            let capabilities = take_u32(&mut buf)?;
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::ClientHello {
                proto_version,
                width,
                height,
                scale_x100,
                preferred_encoding,
                capabilities,
            })
        }
        MSG_RESIZE => {
            let width = take_u32(&mut buf)?;
            let height = take_u32(&mut buf)?;
            validate_dimensions(width, height)?;
            let scale_x100 = take_u16(&mut buf)?;
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::Resize {
                width,
                height,
                scale_x100,
            })
        }
        MSG_POINTER_MOVE => {
            let x = take_u32(&mut buf)?;
            let y = take_u32(&mut buf)?;
            let extent_w = take_u32(&mut buf)?;
            let extent_h = take_u32(&mut buf)?;
            if extent_w == 0 || extent_h == 0 {
                return Err(Error::DisplayInvalidMessage("zero pointer extent"));
            }
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::PointerMove {
                x,
                y,
                extent_w,
                extent_h,
            })
        }
        MSG_POINTER_BUTTON => {
            let button = take_u32(&mut buf)?;
            let pressed = match take_u8(&mut buf)? {
                0 => false,
                1 => true,
                _ => return Err(Error::DisplayInvalidMessage("invalid bool")),
            };
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::PointerButton { button, pressed })
        }
        MSG_POINTER_SCROLL => {
            let axis = ScrollAxis::from_u8(take_u8(&mut buf)?)?;
            let delta_120 = take_i32(&mut buf)?;
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::PointerScroll { axis, delta_120 })
        }
        MSG_KEY_EVENT => {
            let evdev_keycode = take_u32(&mut buf)?;
            let pressed = match take_u8(&mut buf)? {
                0 => false,
                1 => true,
                _ => return Err(Error::DisplayInvalidMessage("invalid bool")),
            };
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::KeyEvent {
                evdev_keycode,
                pressed,
            })
        }
        MSG_MODIFIERS => {
            let depressed = take_u32(&mut buf)?;
            let latched = take_u32(&mut buf)?;
            let locked = take_u32(&mut buf)?;
            let group = take_u32(&mut buf)?;
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::Modifiers {
                depressed,
                latched,
                locked,
                group,
            })
        }
        MSG_CLIPBOARD_CLIENT => {
            let (mime_type, data) = decode_clipboard_payload(&mut buf)?;
            Ok(DisplayClientMsg::ClipboardSet { mime_type, data })
        }
        MSG_REQUEST_KEYFRAME => {
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::RequestKeyframe)
        }
        MSG_PING => {
            let nonce = take_u64(&mut buf)?;
            ensure_consumed(&buf)?;
            Ok(DisplayClientMsg::Ping { nonce })
        }
        other => Err(Error::DisplayUnknownMsgType(other)),
    }
}

async fn read_envelope<R: AsyncRead + Unpin + ?Sized>(r: &mut R) -> Result<(u8, Bytes)> {
    let mut hdr = [0u8; DISPLAY_HEADER_SIZE];
    read_full(r, &mut hdr).await?;
    let msg_type = hdr[0];
    let len = u32::from_be_bytes([hdr[2], hdr[3], hdr[4], hdr[5]]) as usize;
    if len > MAX_DISPLAY_FRAME_SIZE {
        return Err(Error::DisplayFrameTooLarge {
            len,
            max: MAX_DISPLAY_FRAME_SIZE,
        });
    }
    let mut data = vec![0u8; len];
    if len > 0 {
        read_full(r, &mut data).await?;
    }
    Ok((msg_type, Bytes::from(data)))
}

/// Writes a [`DisplayServerMsg`] to an async stream and flushes it.
pub async fn write_server_msg<W: AsyncWrite + Unpin + ?Sized>(
    w: &mut W,
    msg: &DisplayServerMsg,
) -> Result<()> {
    let raw = encode_server_msg(msg)?;
    w.write_all(&raw).await?;
    w.flush().await?;
    Ok(())
}

/// Reads a [`DisplayServerMsg`] from an async stream.
pub async fn read_server_msg<R: AsyncRead + Unpin + ?Sized>(r: &mut R) -> Result<DisplayServerMsg> {
    let (msg_type, payload) = read_envelope(r).await?;
    decode_server_payload(msg_type, payload)
}

/// Writes a [`DisplayClientMsg`] to an async stream and flushes it.
pub async fn write_client_msg<W: AsyncWrite + Unpin + ?Sized>(
    w: &mut W,
    msg: &DisplayClientMsg,
) -> Result<()> {
    let raw = encode_client_msg(msg)?;
    w.write_all(&raw).await?;
    w.flush().await?;
    Ok(())
}

/// Reads a [`DisplayClientMsg`] from an async stream.
pub async fn read_client_msg<R: AsyncRead + Unpin + ?Sized>(r: &mut R) -> Result<DisplayClientMsg> {
    let (msg_type, payload) = read_envelope(r).await?;
    decode_client_payload(msg_type, payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn server_messages_round_trip() {
        let msgs = vec![
            DisplayServerMsg::ServerHello {
                proto_version: DISPLAY_PROTO_VERSION,
                width: 2560,
                height: 1600,
                scale_x100: 200,
                pixel_format: PixelFormat::Bgra8888,
                capabilities: CAP_RAW_BGRA | CAP_RESIZE | CAP_CLIPBOARD,
            },
            DisplayServerMsg::FrameTiles(FrameTiles {
                seq: 42,
                timestamp_us: 1_234_567,
                width: 1280,
                height: 800,
                scale_x100: 200,
                tiles: vec![
                    Tile {
                        x: 10,
                        y: 20,
                        width: 4,
                        height: 2,
                        stride: 16,
                        encoding: TileEncoding::RawBgra,
                        data: Bytes::from(vec![0xAB; 32]),
                    },
                    Tile {
                        x: 100,
                        y: 200,
                        width: 64,
                        height: 64,
                        stride: 0,
                        encoding: TileEncoding::Jpeg,
                        data: Bytes::from_static(b"\xff\xd8\xff\xd9"),
                    },
                ],
            }),
            DisplayServerMsg::ClipboardData {
                mime_type: "text/plain;charset=utf-8".into(),
                data: Bytes::from_static(b"hello from wayland"),
            },
            DisplayServerMsg::CursorShape {
                hotspot_x: 4,
                hotspot_y: 2,
                width: 2,
                height: 2,
                bgra: Bytes::from(vec![0xFF; 16]),
            },
            DisplayServerMsg::AudioPacket {
                timestamp_us: 999,
                sample_rate: 48_000,
                channels: 2,
                codec: AudioCodec::Opus,
                data: Bytes::from_static(b"\x01\x02\x03"),
            },
            DisplayServerMsg::Pong {
                nonce: 0xDEAD_BEEF,
                guest_time_us: 555_000,
            },
            DisplayServerMsg::ErrorNotice {
                code: 500,
                message: "compositor restarted".into(),
            },
        ];

        for msg in msgs {
            let encoded = encode_server_msg(&msg).unwrap();
            assert_eq!(decode_server_msg(encoded.clone()).unwrap(), msg);

            let mut wire = Vec::new();
            write_server_msg(&mut wire, &msg).await.unwrap();
            assert_eq!(wire.as_slice(), encoded.as_ref());
            let decoded = read_server_msg(&mut wire.as_slice()).await.unwrap();
            assert_eq!(decoded, msg);
        }
    }

    #[tokio::test]
    async fn client_messages_round_trip() {
        let msgs = vec![
            DisplayClientMsg::ClientHello {
                proto_version: DISPLAY_PROTO_VERSION,
                width: 1440,
                height: 900,
                scale_x100: 200,
                preferred_encoding: TileEncoding::RawBgra,
                capabilities: CAP_RAW_BGRA | CAP_RESIZE | CAP_CLIPBOARD,
            },
            DisplayClientMsg::Resize {
                width: 1920,
                height: 1080,
                scale_x100: 200,
            },
            DisplayClientMsg::PointerMove {
                x: 640,
                y: 400,
                extent_w: 1280,
                extent_h: 800,
            },
            DisplayClientMsg::PointerButton {
                button: 0x110,
                pressed: true,
            },
            DisplayClientMsg::PointerScroll {
                axis: ScrollAxis::Vertical,
                delta_120: -120,
            },
            DisplayClientMsg::KeyEvent {
                evdev_keycode: 30,
                pressed: true,
            },
            DisplayClientMsg::Modifiers {
                depressed: 1,
                latched: 0,
                locked: 2,
                group: 0,
            },
            DisplayClientMsg::ClipboardSet {
                mime_type: "text/plain;charset=utf-8".into(),
                data: Bytes::from_static(b"hello from macos"),
            },
            DisplayClientMsg::RequestKeyframe,
            DisplayClientMsg::Ping { nonce: 77 },
        ];

        for msg in msgs {
            let encoded = encode_client_msg(&msg).unwrap();
            assert_eq!(decode_client_msg(encoded.clone()).unwrap(), msg);

            let mut wire = Vec::new();
            write_client_msg(&mut wire, &msg).await.unwrap();
            let decoded = read_client_msg(&mut wire.as_slice()).await.unwrap();
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn rejects_invalid_tiles_and_bounds() {
        // Tile outside frame bounds.
        let bad_bounds = DisplayServerMsg::FrameTiles(FrameTiles {
            seq: 1,
            timestamp_us: 0,
            width: 100,
            height: 100,
            scale_x100: 100,
            tiles: vec![Tile {
                x: 90,
                y: 0,
                width: 20,
                height: 10,
                stride: 80,
                encoding: TileEncoding::RawBgra,
                data: Bytes::from(vec![0; 800]),
            }],
        });
        assert!(matches!(
            encode_server_msg(&bad_bounds),
            Err(Error::DisplayInvalidMessage(_))
        ));

        // Raw tile byte length mismatch.
        let bad_len = DisplayServerMsg::FrameTiles(FrameTiles {
            seq: 1,
            timestamp_us: 0,
            width: 100,
            height: 100,
            scale_x100: 100,
            tiles: vec![Tile {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
                stride: 16,
                encoding: TileEncoding::RawBgra,
                data: Bytes::from(vec![0; 60]), // should be 64
            }],
        });
        assert!(matches!(
            encode_server_msg(&bad_len),
            Err(Error::DisplayInvalidMessage(_))
        ));

        // Oversized frame header on decode.
        let mut hdr = Vec::new();
        hdr.push(MSG_PONG);
        hdr.push(0);
        hdr.extend_from_slice(&((MAX_DISPLAY_FRAME_SIZE as u32) + 1).to_be_bytes());
        assert!(matches!(
            decode_server_msg(Bytes::from(hdr)),
            Err(Error::DisplayFrameTooLarge { .. })
        ));

        // Unknown message type.
        let unknown = Bytes::from_static(&[0x7E, 0, 0, 0, 0, 0]);
        assert!(matches!(
            decode_server_msg(unknown),
            Err(Error::DisplayUnknownMsgType(0x7E))
        ));
    }
}
