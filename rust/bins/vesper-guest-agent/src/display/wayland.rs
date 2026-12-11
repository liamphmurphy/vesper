//! Pure-Rust wlroots Wayland client for headless `labwc` capture, dynamic
//! Retina resize, virtual pointer/keyboard injection, and clipboard sync.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use vesper_guest_proto::display::{
    CAP_CLIPBOARD, CAP_RAW_BGRA, CAP_RESIZE, ScrollAxis, Tile, TileEncoding,
};

use crate::display::wl_wire::{
    ShmBuffer, WlBuilder, WlConn, WlMsg, WlReader, create_sealed_memfd_from_bytes,
};

const WL_DISPLAY_ID: u32 = 1;
const WL_SHM_FORMAT_ARGB8888: u32 = 0;
const WL_SHM_FORMAT_XRGB8888: u32 = 1;
const WL_SHM_FORMAT_ABGR8888: u32 = 0x3432_4241;
const WL_SHM_FORMAT_XBGR8888: u32 = 0x3432_4258;
const WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1: u32 = 1;
const SCREENCOPY_FLAG_Y_INVERT: u32 = 1;

/// Current display geometry reported by the guest compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayGeometry {
    pub width: u32,
    pub height: u32,
    /// Scale factor in hundredths (`200` = 2.0× Retina, `100` = 1.0×).
    pub scale_x100: u16,
}

/// Rectangular damage region in pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// One captured compositor frame ready to send as [`vesper_guest_proto::FrameTiles`].
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub timestamp_us: u64,
    pub width: u32,
    pub height: u32,
    pub scale_x100: u16,
    pub tiles: Vec<Tile>,
}

/// Pluggable guest display backend (real [`WaylandBackend`] on Linux, or an
/// in-memory fake backend in unit/integration tests).
pub trait DisplayBackend: Send {
    fn geometry(&self) -> DisplayGeometry;
    fn capabilities(&self) -> u32;
    fn capture_frame(&mut self, full_keyframe: bool) -> Result<Option<CapturedFrame>, String>;
    /// Polls for the next captured frame without blocking longer than `wait`.
    /// Returning `Ok(None)` means no compositor damage arrived within `wait`
    /// while any in-flight `copy_with_damage` stays armed for the next poll.
    fn capture_frame_poll(
        &mut self,
        full_keyframe: bool,
        wait: Duration,
    ) -> Result<Option<CapturedFrame>, String> {
        let _ = wait;
        self.capture_frame(full_keyframe)
    }
    fn resize(
        &mut self,
        width: u32,
        height: u32,
        scale_x100: u16,
    ) -> Result<DisplayGeometry, String>;
    fn pointer_move(&mut self, x: u32, y: u32, extent_w: u32, extent_h: u32) -> Result<(), String>;
    fn pointer_button(&mut self, button: u32, pressed: bool) -> Result<(), String>;
    fn pointer_scroll(&mut self, axis: ScrollAxis, delta_120: i32) -> Result<(), String>;
    fn key_event(&mut self, evdev_keycode: u32, pressed: bool) -> Result<(), String>;
    fn modifiers(
        &mut self,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    ) -> Result<(), String>;
    fn set_clipboard(&mut self, mime_type: String, data: Bytes) -> Result<(), String>;
    fn poll_clipboard(&mut self) -> Result<Option<(String, Bytes)>, String>;
}

/// Extracts cropped BGRA8888 [`Tile`]s for `damage_rects` (or the whole frame when
/// `full_keyframe` is true or damage covers >= 65% of pixels).
#[allow(clippy::too_many_arguments)]
pub fn extract_tiles_from_bgra(
    src: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    y_invert: bool,
    swap_rb: bool,
    force_opaque: bool,
    damage_rects: &[DamageRect],
    full_keyframe: bool,
) -> Result<Vec<Tile>, String> {
    if width == 0 || height == 0 {
        return Err("empty frame dimensions".into());
    }
    let min_stride = width
        .checked_mul(4)
        .ok_or_else(|| "frame stride overflow".to_owned())?;
    if stride < min_stride {
        return Err(format!("invalid stride {stride} < {min_stride}"));
    }
    let required = (stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "frame byte size overflow".to_owned())?;
    if src.len() < required {
        return Err(format!("framebuffer truncated: {} < {required}", src.len()));
    }

    let clamped: Vec<DamageRect> = if full_keyframe || damage_rects.is_empty() {
        vec![DamageRect {
            x: 0,
            y: 0,
            width,
            height,
        }]
    } else {
        let mut rects = Vec::with_capacity(damage_rects.len());
        let mut area: u64 = 0;
        for r in damage_rects {
            if r.x >= width || r.y >= height || r.width == 0 || r.height == 0 {
                continue;
            }
            let w = r.width.min(width - r.x);
            let h = r.height.min(height - r.y);
            if w > 0 && h > 0 {
                area = area.saturating_add(u64::from(w) * u64::from(h));
                rects.push(DamageRect {
                    x: r.x,
                    y: r.y,
                    width: w,
                    height: h,
                });
            }
        }
        let total = u64::from(width) * u64::from(height);
        if rects.is_empty() {
            return Ok(Vec::new());
        }
        // Coalesce heavily fragmented damage into a single full-frame tile.
        if area * 100 >= total * 65 || rects.len() > 64 {
            vec![DamageRect {
                x: 0,
                y: 0,
                width,
                height,
            }]
        } else {
            rects
        }
    };

    let mut tiles = Vec::with_capacity(clamped.len());
    for rect in clamped {
        let tile_stride = rect.width * 4;
        let mut out = vec![0u8; (tile_stride as usize) * (rect.height as usize)];
        for row in 0..rect.height {
            let dst_y = rect.y + row;
            let src_y = if y_invert { height - 1 - dst_y } else { dst_y };
            let src_off = (src_y as usize) * (stride as usize) + (rect.x as usize) * 4;
            let dst_off = (row as usize) * (tile_stride as usize);
            let row_bytes = tile_stride as usize;
            let src_row = &src[src_off..src_off + row_bytes];
            let dst_row = &mut out[dst_off..dst_off + row_bytes];
            if !swap_rb && !force_opaque {
                dst_row.copy_from_slice(src_row);
            } else {
                for (s, d) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    if swap_rb {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                    } else {
                        d[0] = s[0];
                        d[1] = s[1];
                        d[2] = s[2];
                    }
                    d[3] = if force_opaque { 0xFF } else { s[3] };
                }
            }
        }
        tiles.push(Tile {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            stride: tile_stride,
            encoding: TileEncoding::RawBgra,
            data: Bytes::from(out),
        });
    }

    Ok(tiles)
}

#[derive(Debug, Default)]
struct BoundGlobals {
    wl_shm: Option<u32>,
    wl_seat: Option<u32>,
    wl_output: Option<u32>,
    screencopy_mgr: Option<(u32, u32)>, // (id, version)
    output_mgr: Option<(u32, u32)>,     // (id, version)
    virtual_pointer_mgr: Option<(u32, u32)>,
    virtual_keyboard_mgr: Option<(u32, u32)>,
    data_control_mgr: Option<(u32, u32)>,
}

enum CaptureStage {
    AwaitingBuffer {
        chosen_buf: Option<(u32, u32, u32, u32)>,
    },
    AwaitingReady {
        fmt: u32,
        width: u32,
        height: u32,
        stride: u32,
        flags: u32,
        damage: Vec<DamageRect>,
    },
}

struct PendingCapture {
    frame_id: u32,
    full_keyframe: bool,
    stage: CaptureStage,
}

/// Pure-Rust Wayland client speaking wlroots protocols directly over a Unix socket.
pub struct WaylandBackend {
    conn: WlConn,
    globals: BoundGlobals,
    virtual_pointer: Option<u32>,
    virtual_keyboard: Option<u32>,
    data_control_device: Option<u32>,
    active_data_source: Option<u32>,
    active_clipboard: Option<(String, Bytes)>,
    pending_offers: HashMap<u32, Vec<String>>,
    pending_host_clipboard: Option<(String, Bytes)>,
    output_head: Option<u32>,
    output_serial: u32,
    geometry: DisplayGeometry,
    shm: Option<ShmBuffer>,
    shm_pool_id: Option<u32>,
    shm_buffer_id: Option<u32>,
    shm_dims: (u32, u32, u32, u32), // (w, h, stride, format)
    pending_capture: Option<PendingCapture>,
    ready_frame: Option<CapturedFrame>,
    start_instant: Instant,
}

impl WaylandBackend {
    /// Connects to a Wayland compositor Unix socket and binds all supported globals.
    pub fn connect(socket_path: &Path, initial: DisplayGeometry) -> Result<Self, String> {
        let conn = WlConn::connect(socket_path)
            .map_err(|e| format!("connect wayland {}: {e}", socket_path.display()))?;
        Self::from_conn(conn, initial)
    }

    /// Initializes a Wayland backend over an already-connected [`WlConn`] (used by tests).
    pub fn from_conn(conn: WlConn, initial: DisplayGeometry) -> Result<Self, String> {
        let mut backend = Self {
            conn,
            globals: BoundGlobals::default(),
            virtual_pointer: None,
            virtual_keyboard: None,
            data_control_device: None,
            active_data_source: None,
            active_clipboard: None,
            pending_offers: HashMap::new(),
            pending_host_clipboard: None,
            output_head: None,
            output_serial: 0,
            geometry: initial,
            shm: None,
            shm_pool_id: None,
            shm_buffer_id: None,
            shm_dims: (0, 0, 0, 0),
            pending_capture: None,
            ready_frame: None,
            start_instant: Instant::now(),
        };
        backend.bootstrap()?;
        Ok(backend)
    }

    fn timestamp_ms(&self) -> u32 {
        u32::try_from(self.start_instant.elapsed().as_millis()).unwrap_or(u32::MAX)
    }

    fn bootstrap(&mut self) -> Result<(), String> {
        let registry_id = self.conn.alloc_id();
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(registry_id)
                    .finish(WL_DISPLAY_ID, 1),
            )
            .map_err(|e| format!("wl_display::get_registry: {e}"))?;

        let mut advertised: Vec<(u32, String, u32)> = Vec::new();
        self.roundtrip(|backend, mut msg| {
            if msg.object_id == registry_id && msg.opcode == 0 {
                let mut rd = WlReader::new(&mut msg);
                if let (Ok(name), Ok(iface), Ok(ver)) = (rd.u32(), rd.str(), rd.u32()) {
                    advertised.push((name, iface, ver));
                }
            } else {
                backend.handle_background_event(msg);
            }
        })?;

        for (name, iface, ver) in advertised {
            match iface.as_str() {
                "wl_shm" if self.globals.wl_shm.is_none() => {
                    let id = self.bind_global(registry_id, name, &iface, 1)?;
                    self.globals.wl_shm = Some(id);
                }
                "wl_seat" if self.globals.wl_seat.is_none() => {
                    let id = self.bind_global(registry_id, name, &iface, ver.min(7))?;
                    self.globals.wl_seat = Some(id);
                }
                "wl_output" if self.globals.wl_output.is_none() => {
                    let id = self.bind_global(registry_id, name, &iface, ver.min(4))?;
                    self.globals.wl_output = Some(id);
                }
                "zwlr_screencopy_manager_v1" if self.globals.screencopy_mgr.is_none() => {
                    let v = ver.min(3);
                    let id = self.bind_global(registry_id, name, &iface, v)?;
                    self.globals.screencopy_mgr = Some((id, v));
                }
                "zwlr_output_manager_v1" if self.globals.output_mgr.is_none() => {
                    let v = ver.min(4);
                    let id = self.bind_global(registry_id, name, &iface, v)?;
                    self.globals.output_mgr = Some((id, v));
                }
                "zwlr_virtual_pointer_manager_v1" if self.globals.virtual_pointer_mgr.is_none() => {
                    let v = ver.min(2);
                    let id = self.bind_global(registry_id, name, &iface, v)?;
                    self.globals.virtual_pointer_mgr = Some((id, v));
                }
                "zwp_virtual_keyboard_manager_v1"
                    if self.globals.virtual_keyboard_mgr.is_none() =>
                {
                    let v = ver.min(1);
                    let id = self.bind_global(registry_id, name, &iface, v)?;
                    self.globals.virtual_keyboard_mgr = Some((id, v));
                }
                "zwlr_data_control_manager_v1" if self.globals.data_control_mgr.is_none() => {
                    let v = ver.min(2);
                    let id = self.bind_global(registry_id, name, &iface, v)?;
                    self.globals.data_control_mgr = Some((id, v));
                }
                _ => {}
            }
        }

        if self.globals.wl_shm.is_none() {
            return Err("wayland compositor did not advertise wl_shm".into());
        }
        if self.globals.wl_output.is_none() {
            return Err("wayland compositor did not advertise wl_output".into());
        }
        if self.globals.screencopy_mgr.is_none() {
            return Err("wayland compositor did not advertise zwlr_screencopy_manager_v1".into());
        }

        // Create virtual input & clipboard devices when advertised.
        let seat = self.globals.wl_seat.unwrap_or(0);
        if let Some((mgr_id, _)) = self.globals.virtual_pointer_mgr {
            let ptr_id = self.conn.alloc_id();
            self.conn
                .send(
                    &WlBuilder::new()
                        .put_u32(seat)
                        .put_u32(ptr_id)
                        .finish(mgr_id, 0),
                )
                .map_err(|e| format!("create_virtual_pointer: {e}"))?;
            self.virtual_pointer = Some(ptr_id);
        }
        if let (Some((mgr_id, _)), Some(seat_id)) =
            (self.globals.virtual_keyboard_mgr, self.globals.wl_seat)
        {
            let kbd_id = self.conn.alloc_id();
            self.conn
                .send(
                    &WlBuilder::new()
                        .put_u32(seat_id)
                        .put_u32(kbd_id)
                        .finish(mgr_id, 0),
                )
                .map_err(|e| format!("create_virtual_keyboard: {e}"))?;
            self.upload_default_keymap(kbd_id)?;
            self.virtual_keyboard = Some(kbd_id);
        }
        if let (Some((mgr_id, _)), Some(seat_id)) =
            (self.globals.data_control_mgr, self.globals.wl_seat)
        {
            let dev_id = self.conn.alloc_id();
            self.conn
                .send(
                    &WlBuilder::new()
                        .put_u32(dev_id)
                        .put_u32(seat_id)
                        .finish(mgr_id, 1),
                )
                .map_err(|e| format!("get_data_device: {e}"))?;
            self.data_control_device = Some(dev_id);
        }

        // Second roundtrip collects output_manager head/serial and initial selection offers.
        self.roundtrip(|backend, msg| backend.handle_background_event(msg))?;
        Ok(())
    }

    fn bind_global(
        &mut self,
        registry_id: u32,
        name: u32,
        iface: &str,
        version: u32,
    ) -> Result<u32, String> {
        let new_id = self.conn.alloc_id();
        let msg = WlBuilder::new()
            .put_u32(name)
            .put_str(iface)
            .put_u32(version)
            .put_u32(new_id)
            .finish(registry_id, 0);
        self.conn
            .send(&msg)
            .map_err(|e| format!("wl_registry::bind {iface}: {e}"))?;
        Ok(new_id)
    }

    fn upload_default_keymap(&mut self, kbd_id: u32) -> Result<(), String> {
        let keymap_bytes = MINIMAL_US_XKB_KEYMAP.as_bytes();
        let fd = create_sealed_memfd_from_bytes(keymap_bytes)
            .map_err(|e| format!("create keymap memfd: {e}"))?;
        let size = u32::try_from(keymap_bytes.len()).unwrap_or(0);
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1)
                    .put_fd(fd)
                    .put_u32(size)
                    .finish(kbd_id, 0),
            )
            .map_err(|e| format!("virtual_keyboard::keymap: {e}"))
    }

    fn roundtrip<F>(&mut self, mut on_event: F) -> Result<(), String>
    where
        F: FnMut(&mut Self, WlMsg),
    {
        let cb_id = self.conn.alloc_id();
        self.conn
            .send(&WlBuilder::new().put_u32(cb_id).finish(WL_DISPLAY_ID, 0))
            .map_err(|e| format!("wl_display::sync: {e}"))?;
        loop {
            let mut msg = self
                .conn
                .recv()
                .map_err(|e| format!("wayland recv during roundtrip: {e}"))?;
            if msg.object_id == cb_id && msg.opcode == 0 {
                if !msg.fds.is_empty() {
                    self.conn.reclaim_fds(msg.fds);
                }
                return Ok(());
            }
            if msg.object_id == WL_DISPLAY_ID && msg.opcode == 0 {
                let mut rd = WlReader::new(&mut msg);
                let obj = rd.u32().unwrap_or(0);
                let code = rd.u32().unwrap_or(0);
                let text = rd.str().unwrap_or_default();
                return Err(format!("wl_display error obj={obj} code={code}: {text}"));
            }
            on_event(self, msg);
        }
    }

    fn handle_background_event(&mut self, mut msg: WlMsg) {
        let object_id = msg.object_id;
        let opcode = msg.opcode;

        // zwlr_output_manager_v1 events: 0=head(new_id), 1=done(serial)
        if let Some((mgr_id, _)) = self.globals.output_mgr
            && object_id == mgr_id
        {
            let mut rd = WlReader::new(&mut msg);
            match opcode {
                0 => {
                    if let Ok(head_id) = rd.u32() {
                        self.output_head = Some(head_id);
                    }
                }
                1 => {
                    if let Ok(serial) = rd.u32() {
                        self.output_serial = serial;
                    }
                }
                _ => {}
            }
            self.conn.reclaim_fds(rd.into_remaining_fds());
            return;
        }

        // zwlr_data_control_device_v1 events: 0=data_offer(new_id), 1=selection(id)
        if self.data_control_device == Some(object_id) {
            let mut rd = WlReader::new(&mut msg);
            let selected_offer = match opcode {
                0 => {
                    if let Ok(offer_id) = rd.u32() {
                        self.pending_offers.insert(offer_id, Vec::new());
                    }
                    None
                }
                1 => rd.u32().ok().filter(|id| *id != 0),
                _ => None,
            };
            self.conn.reclaim_fds(rd.into_remaining_fds());
            if let Some(offer_id) = selected_offer
                && let Some(mimes) = self.pending_offers.remove(&offer_id)
            {
                self.read_clipboard_offer(offer_id, &mimes);
            }
            return;
        }

        // zwlr_data_control_offer_v1 event: 0=offer(mime_type)
        if let Some(mimes) = self.pending_offers.get_mut(&object_id)
            && opcode == 0
        {
            let mut rd = WlReader::new(&mut msg);
            if let Ok(mime) = rd.str() {
                mimes.push(mime);
            }
            self.conn.reclaim_fds(rd.into_remaining_fds());
            return;
        }

        // zwlr_data_control_source_v1 events: 0=send(mime, fd), 1=cancelled
        if self.active_data_source == Some(object_id) {
            match opcode {
                0 => {
                    let mut rd = WlReader::new(&mut msg);
                    let _mime = rd.str();
                    if let Ok(fd) = rd.take_fd()
                        && let Some((_, ref bytes)) = self.active_clipboard
                    {
                        let mut f = std::fs::File::from(fd);
                        let _ = f.write_all(bytes);
                    }
                    self.conn.reclaim_fds(rd.into_remaining_fds());
                }
                1 => {
                    self.active_data_source = None;
                    self.conn.reclaim_fds(msg.fds);
                }
                _ => {
                    self.conn.reclaim_fds(msg.fds);
                }
            }
            return;
        }

        if !msg.fds.is_empty() {
            self.conn.reclaim_fds(msg.fds);
        }
    }

    fn read_clipboard_offer(&mut self, offer_id: u32, mimes: &[String]) {
        let preferred = [
            "text/plain;charset=utf-8",
            "UTF8_STRING",
            "text/plain",
            "image/png",
        ];
        let Some(chosen) = preferred
            .iter()
            .find(|p| mimes.iter().any(|m| m == *p))
            .map(|s| (*s).to_owned())
        else {
            return;
        };

        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-int array for pipe(2).
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return;
        }
        // SAFETY: both descriptors were freshly created by pipe(2).
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };

        let send_ok = self
            .conn
            .send(
                &WlBuilder::new()
                    .put_str(&chosen)
                    .put_fd(write_fd)
                    .finish(offer_id, 0),
            )
            .is_ok();
        // Destroy the offer after requesting receive.
        let _ = self.conn.send(&WlBuilder::new().finish(offer_id, 1));
        if !send_ok {
            return;
        }

        let reader = std::fs::File::from(read_fd);
        let mut buf = Vec::new();
        let _ = reader.take(1 << 20).read_to_end(&mut buf);
        if !buf.is_empty() {
            self.pending_host_clipboard = Some((chosen, Bytes::from(buf)));
        }
    }

    fn ensure_shm_buffer(
        &mut self,
        width: u32,
        height: u32,
        stride: u32,
        format: u32,
    ) -> Result<u32, String> {
        if let Some(buf_id) = self.shm_buffer_id
            && self.shm_dims == (width, height, stride, format)
        {
            return Ok(buf_id);
        }
        // Tear down old wl_buffer + wl_shm_pool if geometry changed.
        if let Some(old_buf) = self.shm_buffer_id.take() {
            let _ = self.conn.send(&WlBuilder::new().finish(old_buf, 0));
        }
        if let Some(old_pool) = self.shm_pool_id.take() {
            let _ = self.conn.send(&WlBuilder::new().finish(old_pool, 1));
        }

        let size = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "shm buffer size overflow".to_owned())?;
        let size_i32 =
            i32::try_from(size).map_err(|_| "shm buffer exceeds i32 protocol limit".to_owned())?;
        let shm_id = self
            .globals
            .wl_shm
            .ok_or_else(|| "wl_shm not bound".to_owned())?;

        let shm = ShmBuffer::new(size).map_err(|e| format!("alloc shm buffer: {e}"))?;
        let pool_fd = shm.dup_fd().map_err(|e| format!("dup shm fd: {e}"))?;
        let pool_id = self.conn.alloc_id();
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(pool_id)
                    .put_fd(pool_fd)
                    .put_i32(size_i32)
                    .finish(shm_id, 0),
            )
            .map_err(|e| format!("wl_shm::create_pool: {e}"))?;

        let buf_id = self.conn.alloc_id();
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(buf_id)
                    .put_i32(0)
                    .put_i32(width as i32)
                    .put_i32(height as i32)
                    .put_i32(stride as i32)
                    .put_u32(format)
                    .finish(pool_id, 0),
            )
            .map_err(|e| format!("wl_shm_pool::create_buffer: {e}"))?;

        self.shm = Some(shm);
        self.shm_pool_id = Some(pool_id);
        self.shm_buffer_id = Some(buf_id);
        self.shm_dims = (width, height, stride, format);
        Ok(buf_id)
    }

    fn cancel_pending_capture(&mut self) {
        if let Some(pending) = self.pending_capture.take() {
            let _ = self
                .conn
                .send(&WlBuilder::new().finish(pending.frame_id, 1));
        }
    }

    fn start_capture(&mut self, full_keyframe: bool) -> Result<(), String> {
        let (mgr_id, _) = self
            .globals
            .screencopy_mgr
            .ok_or_else(|| "zwlr_screencopy_manager_v1 not bound".to_owned())?;
        let output_id = self
            .globals
            .wl_output
            .ok_or_else(|| "wl_output not bound".to_owned())?;

        let frame_id = self.conn.alloc_id();
        // overlay_cursor = 1 so the guest cursor renders directly in the framebuffer.
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(frame_id)
                    .put_i32(1)
                    .put_u32(output_id)
                    .finish(mgr_id, 0),
            )
            .map_err(|e| format!("capture_output: {e}"))?;
        self.pending_capture = Some(PendingCapture {
            frame_id,
            full_keyframe,
            stage: CaptureStage::AwaitingBuffer { chosen_buf: None },
        });
        Ok(())
    }

    fn begin_screencopy_transfer(
        &mut self,
        frame_id: u32,
        full_keyframe: bool,
        chosen_buf: Option<(u32, u32, u32, u32)>,
    ) -> Result<CaptureStage, String> {
        let Some((fmt, width, height, stride)) = chosen_buf else {
            let _ = self.conn.send(&WlBuilder::new().finish(frame_id, 1));
            return Err("compositor offered no supported 32-bit SHM pixel format".into());
        };
        let (_, mgr_ver) = self
            .globals
            .screencopy_mgr
            .ok_or_else(|| "zwlr_screencopy_manager_v1 not bound".to_owned())?;
        let wl_buf_id = self.ensure_shm_buffer(width, height, stride, fmt)?;
        let copy_op: u16 = if !full_keyframe && mgr_ver >= 2 { 2 } else { 0 };
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(wl_buf_id)
                    .finish(frame_id, copy_op),
            )
            .map_err(|e| format!("screencopy copy: {e}"))?;
        Ok(CaptureStage::AwaitingReady {
            fmt,
            width,
            height,
            stride,
            flags: 0,
            damage: Vec::new(),
        })
    }

    fn handle_capture_event(&mut self, mut msg: WlMsg) -> Result<bool, String> {
        let is_capture = self
            .pending_capture
            .as_ref()
            .is_some_and(|p| p.frame_id == msg.object_id);
        if !is_capture {
            return Ok(false);
        }
        if !msg.fds.is_empty() {
            let extra = std::mem::take(&mut msg.fds);
            self.conn.reclaim_fds(extra);
        }
        let Some(mut pending) = self.pending_capture.take() else {
            return Ok(true);
        };
        let frame_id = pending.frame_id;
        let full_keyframe = pending.full_keyframe;
        let mgr_ver = self.globals.screencopy_mgr.map_or(1, |(_, v)| v);

        match &mut pending.stage {
            CaptureStage::AwaitingBuffer { chosen_buf } => match msg.opcode {
                0 => {
                    // buffer(format, width, height, stride)
                    let mut rd = WlReader::new(&mut msg);
                    let fmt = rd.u32().map_err(|e| format!("buffer fmt: {e}"))?;
                    let w = rd.u32().map_err(|e| format!("buffer w: {e}"))?;
                    let h = rd.u32().map_err(|e| format!("buffer h: {e}"))?;
                    let stride = rd.u32().map_err(|e| format!("buffer stride: {e}"))?;
                    if matches!(
                        fmt,
                        WL_SHM_FORMAT_ARGB8888
                            | WL_SHM_FORMAT_XRGB8888
                            | WL_SHM_FORMAT_ABGR8888
                            | WL_SHM_FORMAT_XBGR8888
                    ) {
                        *chosen_buf = Some((fmt, w, h, stride));
                    }
                    if mgr_ver < 3 {
                        pending.stage =
                            self.begin_screencopy_transfer(frame_id, full_keyframe, *chosen_buf)?;
                    }
                    self.pending_capture = Some(pending);
                }
                6 => {
                    // buffer_done (v3)
                    let chosen = *chosen_buf;
                    pending.stage =
                        self.begin_screencopy_transfer(frame_id, full_keyframe, chosen)?;
                    self.pending_capture = Some(pending);
                }
                3 => {
                    // failed
                    let _ = self.conn.send(&WlBuilder::new().finish(frame_id, 1));
                }
                _ => {
                    self.pending_capture = Some(pending);
                }
            },
            CaptureStage::AwaitingReady {
                fmt,
                width,
                height,
                stride,
                flags,
                damage,
            } => match msg.opcode {
                1 => {
                    let mut rd = WlReader::new(&mut msg);
                    *flags = rd.u32().unwrap_or(0);
                    self.pending_capture = Some(pending);
                }
                4 => {
                    let mut rd = WlReader::new(&mut msg);
                    if let (Ok(x), Ok(y), Ok(w), Ok(h)) = (rd.u32(), rd.u32(), rd.u32(), rd.u32()) {
                        damage.push(DamageRect {
                            x,
                            y,
                            width: w,
                            height: h,
                        });
                    }
                    self.pending_capture = Some(pending);
                }
                2 => {
                    // ready: finalize and destroy one-shot screencopy frame.
                    let (fmt, width, height, stride, flags) =
                        (*fmt, *width, *height, *stride, *flags);
                    let damage = std::mem::take(damage);
                    let _ = self.conn.send(&WlBuilder::new().finish(frame_id, 1));

                    self.geometry.width = width;
                    self.geometry.height = height;

                    let shm = self
                        .shm
                        .as_ref()
                        .ok_or_else(|| "missing shm buffer after capture".to_owned())?;
                    let y_invert = (flags & SCREENCOPY_FLAG_Y_INVERT) != 0;
                    let swap_rb = matches!(fmt, WL_SHM_FORMAT_ABGR8888 | WL_SHM_FORMAT_XBGR8888);
                    let force_opaque =
                        matches!(fmt, WL_SHM_FORMAT_XRGB8888 | WL_SHM_FORMAT_XBGR8888);

                    let tiles = extract_tiles_from_bgra(
                        shm.as_slice(),
                        width,
                        height,
                        stride,
                        y_invert,
                        swap_rb,
                        force_opaque,
                        &damage,
                        full_keyframe,
                    )?;
                    if !tiles.is_empty() {
                        let timestamp_us = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX));
                        self.ready_frame = Some(CapturedFrame {
                            timestamp_us,
                            width,
                            height,
                            scale_x100: self.geometry.scale_x100,
                            tiles,
                        });
                    }
                }
                3 => {
                    // failed
                    let _ = self.conn.send(&WlBuilder::new().finish(frame_id, 1));
                }
                _ => {
                    self.pending_capture = Some(pending);
                }
            },
        }
        Ok(true)
    }

    fn drain_pending_events(&mut self) {
        while let Ok(Some(msg)) = self.conn.try_recv(Duration::ZERO) {
            if msg.object_id == WL_DISPLAY_ID && msg.opcode == 0 {
                continue;
            }
            if self
                .pending_capture
                .as_ref()
                .is_some_and(|p| p.frame_id == msg.object_id)
            {
                let _ = self.handle_capture_event(msg);
            } else {
                self.handle_background_event(msg);
            }
        }
    }
}

impl DisplayBackend for WaylandBackend {
    fn geometry(&self) -> DisplayGeometry {
        self.geometry
    }

    fn capabilities(&self) -> u32 {
        let mut caps = CAP_RAW_BGRA;
        if self.globals.output_mgr.is_some() {
            caps |= CAP_RESIZE;
        }
        if self.globals.data_control_mgr.is_some() {
            caps |= CAP_CLIPBOARD;
        }
        caps
    }

    fn capture_frame(&mut self, full_keyframe: bool) -> Result<Option<CapturedFrame>, String> {
        self.capture_frame_poll(full_keyframe, Duration::from_secs(2))
    }

    fn capture_frame_poll(
        &mut self,
        full_keyframe: bool,
        wait: Duration,
    ) -> Result<Option<CapturedFrame>, String> {
        if full_keyframe {
            self.ready_frame = None;
            if self
                .pending_capture
                .as_ref()
                .is_some_and(|p| !p.full_keyframe)
            {
                self.cancel_pending_capture();
            }
        }

        if let Some(frame) = self.ready_frame.take() {
            return Ok(Some(frame));
        }

        if self.pending_capture.is_none() {
            self.start_capture(full_keyframe)?;
        }

        let deadline = Instant::now() + wait;
        loop {
            if let Some(frame) = self.ready_frame.take() {
                return Ok(Some(frame));
            }
            if self.pending_capture.is_none() {
                return Ok(None);
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            match self.conn.try_recv(rem) {
                Ok(Some(mut msg)) => {
                    if msg.object_id == WL_DISPLAY_ID && msg.opcode == 0 {
                        let mut rd = WlReader::new(&mut msg);
                        let obj = rd.u32().unwrap_or(0);
                        let code = rd.u32().unwrap_or(0);
                        let text = rd.str().unwrap_or_default();
                        self.cancel_pending_capture();
                        return Err(format!("wl_display error obj={obj} code={code}: {text}"));
                    }
                    if self
                        .pending_capture
                        .as_ref()
                        .is_some_and(|p| p.frame_id == msg.object_id)
                    {
                        self.handle_capture_event(msg)?;
                    } else {
                        self.handle_background_event(msg);
                    }
                }
                Ok(None) => return Ok(None),
                Err(e) => {
                    self.cancel_pending_capture();
                    return Err(format!("screencopy recv: {e}"));
                }
            }
            if let Some(frame) = self.ready_frame.take() {
                return Ok(Some(frame));
            }
            if Instant::now() >= deadline && !self.conn.has_buffered_msg() {
                return Ok(None);
            }
        }
    }

    fn resize(
        &mut self,
        width: u32,
        height: u32,
        scale_x100: u16,
    ) -> Result<DisplayGeometry, String> {
        self.cancel_pending_capture();
        self.ready_frame = None;
        let Some((mgr_id, _)) = self.globals.output_mgr else {
            return Err("zwlr_output_manager_v1 not advertised".into());
        };
        let Some(head_id) = self.output_head else {
            return Err("no headless output head advertised yet".into());
        };
        let cfg_id = self.conn.alloc_id();
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(cfg_id)
                    .put_u32(self.output_serial)
                    .finish(mgr_id, 0),
            )
            .map_err(|e| format!("create_configuration: {e}"))?;

        let head_cfg_id = self.conn.alloc_id();
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(head_cfg_id)
                    .put_u32(head_id)
                    .finish(cfg_id, 0),
            )
            .map_err(|e| format!("enable_head: {e}"))?;

        // set_custom_mode(width, height, refresh_mhz = 60_000)
        self.conn
            .send(
                &WlBuilder::new()
                    .put_i32(width as i32)
                    .put_i32(height as i32)
                    .put_i32(60_000)
                    .finish(head_cfg_id, 1),
            )
            .map_err(|e| format!("set_custom_mode: {e}"))?;

        let scale = f64::from(scale_x100.max(100)) / 100.0;
        self.conn
            .send(&WlBuilder::new().put_fixed(scale).finish(head_cfg_id, 4))
            .map_err(|e| format!("set_scale: {e}"))?;

        // apply()
        self.conn
            .send(&WlBuilder::new().finish(cfg_id, 2))
            .map_err(|e| format!("output_configuration::apply: {e}"))?;

        let result: Result<(), String> = loop {
            let msg = self
                .conn
                .recv()
                .map_err(|e| format!("output_configuration wait: {e}"))?;
            if msg.object_id != cfg_id {
                self.handle_background_event(msg);
                continue;
            }
            if !msg.fds.is_empty() {
                self.conn.reclaim_fds(msg.fds);
            }
            match msg.opcode {
                0 => break Ok(()),
                1 => break Err("compositor rejected output configuration".into()),
                2 => break Err("output configuration cancelled (stale serial)".into()),
                _ => {}
            }
        };
        let _ = self.conn.send(&WlBuilder::new().finish(cfg_id, 4));
        result?;

        self.geometry = DisplayGeometry {
            width,
            height,
            scale_x100: scale_x100.max(100),
        };
        Ok(self.geometry)
    }

    fn pointer_move(&mut self, x: u32, y: u32, extent_w: u32, extent_h: u32) -> Result<(), String> {
        let Some(ptr_id) = self.virtual_pointer else {
            return Ok(());
        };
        let t = self.timestamp_ms();
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(t)
                    .put_u32(x)
                    .put_u32(y)
                    .put_u32(extent_w)
                    .put_u32(extent_h)
                    .finish(ptr_id, 1),
            )
            .map_err(|e| format!("pointer motion_absolute: {e}"))?;
        self.conn
            .send(&WlBuilder::new().finish(ptr_id, 4))
            .map_err(|e| format!("pointer frame: {e}"))
    }

    fn pointer_button(&mut self, button: u32, pressed: bool) -> Result<(), String> {
        let Some(ptr_id) = self.virtual_pointer else {
            return Ok(());
        };
        let t = self.timestamp_ms();
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(t)
                    .put_u32(button)
                    .put_u32(u32::from(pressed))
                    .finish(ptr_id, 2),
            )
            .map_err(|e| format!("pointer button: {e}"))?;
        self.conn
            .send(&WlBuilder::new().finish(ptr_id, 4))
            .map_err(|e| format!("pointer frame: {e}"))
    }

    fn pointer_scroll(&mut self, axis: ScrollAxis, delta_120: i32) -> Result<(), String> {
        let Some(ptr_id) = self.virtual_pointer else {
            return Ok(());
        };
        let t = self.timestamp_ms();
        // Convert 120-unit detents to Wayland surface-coordinate pixels (~15 px/detent).
        let value = (f64::from(delta_120) / 120.0) * 15.0;
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(t)
                    .put_u32(axis as u32)
                    .put_fixed(value)
                    .finish(ptr_id, 3),
            )
            .map_err(|e| format!("pointer axis: {e}"))?;
        self.conn
            .send(&WlBuilder::new().finish(ptr_id, 4))
            .map_err(|e| format!("pointer frame: {e}"))
    }

    fn key_event(&mut self, evdev_keycode: u32, pressed: bool) -> Result<(), String> {
        let Some(kbd_id) = self.virtual_keyboard else {
            return Ok(());
        };
        let t = self.timestamp_ms();
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(t)
                    .put_u32(evdev_keycode)
                    .put_u32(u32::from(pressed))
                    .finish(kbd_id, 1),
            )
            .map_err(|e| format!("keyboard key: {e}"))
    }

    fn modifiers(
        &mut self,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    ) -> Result<(), String> {
        let Some(kbd_id) = self.virtual_keyboard else {
            return Ok(());
        };
        self.conn
            .send(
                &WlBuilder::new()
                    .put_u32(depressed)
                    .put_u32(latched)
                    .put_u32(locked)
                    .put_u32(group)
                    .finish(kbd_id, 2),
            )
            .map_err(|e| format!("keyboard modifiers: {e}"))
    }

    fn set_clipboard(&mut self, mime_type: String, data: Bytes) -> Result<(), String> {
        let (Some((mgr_id, _)), Some(dev_id)) =
            (self.globals.data_control_mgr, self.data_control_device)
        else {
            return Ok(());
        };
        if let Some(old) = self.active_data_source.take() {
            let _ = self.conn.send(&WlBuilder::new().finish(old, 1));
        }
        let src_id = self.conn.alloc_id();
        self.conn
            .send(&WlBuilder::new().put_u32(src_id).finish(mgr_id, 0))
            .map_err(|e| format!("create_data_source: {e}"))?;
        self.conn
            .send(&WlBuilder::new().put_str(&mime_type).finish(src_id, 0))
            .map_err(|e| format!("data_source::offer: {e}"))?;
        self.conn
            .send(&WlBuilder::new().put_u32(src_id).finish(dev_id, 0))
            .map_err(|e| format!("data_device::set_selection: {e}"))?;
        self.active_data_source = Some(src_id);
        self.active_clipboard = Some((mime_type, data));
        Ok(())
    }

    fn poll_clipboard(&mut self) -> Result<Option<(String, Bytes)>, String> {
        self.drain_pending_events();
        Ok(self.pending_host_clipboard.take())
    }
}

/// Self-contained US-QWERTY evdev XKB keymap uploaded to `zwp_virtual_keyboard_v1`
/// so `labwc` translates standard Linux evdev keycodes without linking `libxkbcommon`.
const MINIMAL_US_XKB_KEYMAP: &str = concat!(
    "xkb_keymap {\n",
    "xkb_keycodes \"evdev\" {\n",
    "  minimum = 8; maximum = 255;\n",
    "  <ESC> = 9; <AE01> = 10; <AE02> = 11; <AE03> = 12; <AE04> = 13; <AE05> = 14;\n",
    "  <AE06> = 15; <AE07> = 16; <AE08> = 17; <AE09> = 18; <AE10> = 19; <AE11> = 20;\n",
    "  <AE12> = 21; <BKSP> = 22; <TAB> = 23;\n",
    "  <AD01> = 24; <AD02> = 25; <AD03> = 26; <AD04> = 27; <AD05> = 28; <AD06> = 29;\n",
    "  <AD07> = 30; <AD08> = 31; <AD09> = 32; <AD10> = 33; <AD11> = 34; <AD12> = 35;\n",
    "  <RTRN> = 36; <LCTL> = 37;\n",
    "  <AC01> = 38; <AC02> = 39; <AC03> = 40; <AC04> = 41; <AC05> = 42; <AC06> = 43;\n",
    "  <AC07> = 44; <AC08> = 45; <AC09> = 46; <AC10> = 47; <AC11> = 48; <TLDE> = 49;\n",
    "  <LFSH> = 50; <BKSL> = 51;\n",
    "  <AB01> = 52; <AB02> = 53; <AB03> = 54; <AB04> = 55; <AB05> = 56; <AB06> = 57;\n",
    "  <AB07> = 58; <AB08> = 59; <AB09> = 60; <AB10> = 61; <RTSH> = 62;\n",
    "  <LALT> = 64; <SPCE> = 65; <CAPS> = 66;\n",
    "  <UP> = 111; <LEFT> = 113; <RGHT> = 114; <DOWN> = 116; <DELE> = 119;\n",
    "  <LWIN> = 133; <RCTL> = 105; <RALT> = 108;\n",
    "};\n",
    "xkb_types \"basic\" {\n",
    "  virtual_modifiers Alt,Super;\n",
    "  type \"ONE_LEVEL\" { modifiers = none; level_name[Level1] = \"Any\"; };\n",
    "  type \"TWO_LEVEL\" { modifiers = Shift; map[Shift] = Level2; level_name[Level1] = \"Base\"; level_name[Level2] = \"Shift\"; };\n",
    "  type \"ALPHABETIC\" { modifiers = Shift+Lock; map[Shift] = Level2; map[Lock] = Level2; level_name[Level1] = \"Base\"; level_name[Level2] = \"Caps\"; };\n",
    "};\n",
    "xkb_compatibility \"basic\" {\n",
    "  interpret Any+AnyOf(all) { action = SetMods(modifiers=modMapMods); };\n",
    "};\n",
    "xkb_symbols \"us\" {\n",
    "  key <ESC>  { [ Escape ] };\n",
    "  key <AE01> { [ 1, exclam ] }; key <AE02> { [ 2, at ] }; key <AE03> { [ 3, numbersign ] };\n",
    "  key <AE04> { [ 4, dollar ] }; key <AE05> { [ 5, percent ] }; key <AE06> { [ 6, asciicircum ] };\n",
    "  key <AE07> { [ 7, ampersand ] }; key <AE08> { [ 8, asterisk ] }; key <AE09> { [ 9, parenleft ] };\n",
    "  key <AE10> { [ 0, parenright ] }; key <AE11> { [ minus, underscore ] }; key <AE12> { [ equal, plus ] };\n",
    "  key <BKSP> { [ BackSpace ] }; key <TAB> { [ Tab ] }; key <RTRN> { [ Return ] };\n",
    "  key <AD01> { [ q, Q ] }; key <AD02> { [ w, W ] }; key <AD03> { [ e, E ] }; key <AD04> { [ r, R ] };\n",
    "  key <AD05> { [ t, T ] }; key <AD06> { [ y, Y ] }; key <AD07> { [ u, U ] }; key <AD08> { [ i, I ] };\n",
    "  key <AD09> { [ o, O ] }; key <AD10> { [ p, P ] }; key <AD11> { [ bracketleft, braceleft ] }; key <AD12> { [ bracketright, braceright ] };\n",
    "  key <AC01> { [ a, A ] }; key <AC02> { [ s, S ] }; key <AC03> { [ d, D ] }; key <AC04> { [ f, F ] };\n",
    "  key <AC05> { [ g, G ] }; key <AC06> { [ h, H ] }; key <AC07> { [ j, J ] }; key <AC08> { [ k, K ] };\n",
    "  key <AC09> { [ l, L ] }; key <AC10> { [ semicolon, colon ] }; key <AC11> { [ apostrophe, quotedbl ] }; key <TLDE> { [ grave, asciitilde ] };\n",
    "  key <BKSL> { [ backslash, bar ] };\n",
    "  key <AB01> { [ z, Z ] }; key <AB02> { [ x, X ] }; key <AB03> { [ c, C ] }; key <AB04> { [ v, V ] };\n",
    "  key <AB05> { [ b, B ] }; key <AB06> { [ n, N ] }; key <AB07> { [ m, M ] }; key <AB08> { [ comma, less ] };\n",
    "  key <AB09> { [ period, greater ] }; key <AB10> { [ slash, question ] };\n",
    "  key <SPCE> { [ space ] }; key <CAPS> { [ Caps_Lock ] };\n",
    "  key <LFSH> { [ Shift_L ] }; key <RTSH> { [ Shift_R ] };\n",
    "  key <LCTL> { [ Control_L ] }; key <RCTL> { [ Control_R ] };\n",
    "  key <LALT> { [ Alt_L ] }; key <RALT> { [ Alt_R ] }; key <LWIN> { [ Super_L ] };\n",
    "  key <UP> { [ Up ] }; key <DOWN> { [ Down ] }; key <LEFT> { [ Left ] }; key <RGHT> { [ Right ] }; key <DELE> { [ Delete ] };\n",
    "  modifier_map Shift { <LFSH>, <RTSH> };\n",
    "  modifier_map Lock { <CAPS> };\n",
    "  modifier_map Control { <LCTL>, <RCTL> };\n",
    "  modifier_map Mod1 { <LALT>, <RALT> };\n",
    "  modifier_map Mod4 { <LWIN> };\n",
    "};\n",
    "};\n\0"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_cropped_damage_tiles_with_y_invert_and_rb_swap() {
        // 4x4 RGBA image where pixel (x, y) = [x, y, 0xCC, 0x80].
        let mut buf = vec![0u8; 4 * 4 * 4];
        for y in 0..4u32 {
            for x in 0..4u32 {
                let off = ((y * 4 + x) * 4) as usize;
                buf[off] = x as u8;
                buf[off + 1] = y as u8;
                buf[off + 2] = 0xCC;
                buf[off + 3] = 0x80;
            }
        }

        // Crop 2x2 rect at (1, 1) with y_invert=true, swap_rb=true, force_opaque=true.
        // dst_y=1 -> src_y=2; dst_y=2 -> src_y=1.
        let tiles = extract_tiles_from_bgra(
            &buf,
            4,
            4,
            16,
            true,
            true,
            true,
            &[DamageRect {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            }],
            false,
        )
        .unwrap();

        assert_eq!(tiles.len(), 1);
        let t = &tiles[0];
        assert_eq!((t.x, t.y, t.width, t.height, t.stride), (1, 1, 2, 2, 8));
        // Top-left pixel of tile (dst x=1, y=1 -> src x=1, y=2):
        // src = [1, 2, 0xCC, 0x80] -> swapped + opaque = [0xCC, 2, 1, 0xFF].
        assert_eq!(&t.data[0..4], &[0xCC, 2, 1, 0xFF]);
        // Bottom-right pixel of tile (dst x=2, y=2 -> src x=2, y=1):
        // src = [2, 1, 0xCC, 0x80] -> swapped + opaque = [0xCC, 1, 2, 0xFF].
        assert_eq!(&t.data[12..16], &[0xCC, 1, 2, 0xFF]);
    }

    #[test]
    fn coalesces_large_damage_into_single_full_tile() {
        let buf = vec![0xAAu8; 10 * 10 * 4];
        let tiles = extract_tiles_from_bgra(
            &buf,
            10,
            10,
            40,
            false,
            false,
            false,
            &[DamageRect {
                x: 0,
                y: 0,
                width: 9,
                height: 9, // 81% >= 65% threshold
            }],
            false,
        )
        .unwrap();
        assert_eq!(tiles.len(), 1);
        assert_eq!(
            (tiles[0].x, tiles[0].y, tiles[0].width, tiles[0].height),
            (0, 0, 10, 10)
        );
    }
}
