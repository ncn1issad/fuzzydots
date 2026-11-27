use anyhow::{anyhow, Context, Result};
use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::io;
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::PathBuf;
use tokio::io::unix::AsyncFd;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info};

/// Linux input event button codes (`linux/input-event-codes.h`).
pub const BTN_LEFT: u32 = 0x110; // 272
pub const BTN_RIGHT: u32 = 0x111; // 273
pub const BTN_MIDDLE: u32 = 0x112; // 274

const POINTER_BUTTON_PRESSED: u32 = 1;
const SEAT_CAPABILITY_POINTER: u32 = 1;
const WL_SHM_FORMAT_ARGB8888: u32 = 0;

const LAYER_BOTTOM: u32 = 1;
const ANCHOR_ALL: u32 = 1 | 2 | 4 | 8; // TOP | BOTTOM | LEFT | RIGHT
const KEYBOARD_INTERACTIVITY_NONE: u32 = 0;
const CURSOR_SHAPE_DEFAULT: u32 = 1;

pub const CATCHER_NAMESPACE: &str = "fuzzywalls";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopClick {
    pub button: u32,
    pub x: i32,
    pub y: i32,
    pub output_name: Option<String>,
    pub surface_width: u32,
    pub surface_height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectKind {
    Display,
    Registry,
    SyncCallback,
    Compositor,
    Shm,
    LayerShell,
    Viewporter,
    CursorShapeManager,
    Seat { global_name: u32 },
    Pointer { seat_global: u32 },
    CursorShapeDevice,
    Output { global_name: u32 },
    Surface { output_global: u32 },
    LayerSurface { output_global: u32 },
    Viewport,
    ShmPool,
    Buffer,
}

#[derive(Debug)]
struct CatcherSurface {
    surface_id: u32,
    layer_surface_id: u32,
    viewport_id: Option<u32>,
    own_buffer_id: Option<u32>,
    width: u32,
    height: u32,
}

#[derive(Debug)]
struct OutputState {
    output_id: u32,
    version: u32,
    name: Option<String>,
    catcher: Option<CatcherSurface>,
}

#[derive(Debug)]
struct SeatState {
    seat_id: u32,
    version: u32,
    pointer_id: Option<u32>,
    cursor_shape_device_id: Option<u32>,
    focused_surface: Option<u32>,
    surface_x: f64,
    surface_y: f64,
}

struct WireWriter {
    buf: Vec<u8>,
}

impl WireWriter {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(64),
        }
    }

    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_ne_bytes());
    }

    fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_ne_bytes());
    }

    fn string(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let len_with_nul = (bytes.len() + 1) as u32;
        self.u32(len_with_nul);
        self.buf.extend_from_slice(bytes);
        self.buf.push(0);
        let rem = (bytes.len() + 1) % 4;
        if rem != 0 {
            for _ in 0..(4 - rem) {
                self.buf.push(0);
            }
        }
    }

    fn finish(self, object_id: u32, opcode: u16) -> Vec<u8> {
        let size = 8 + self.buf.len();
        debug_assert!(size % 4 == 0 && size <= u16::MAX as usize);
        let mut msg = Vec::with_capacity(size);
        msg.extend_from_slice(&object_id.to_ne_bytes());
        let word1 = ((size as u32) << 16) | u32::from(opcode);
        msg.extend_from_slice(&word1.to_ne_bytes());
        msg.extend_from_slice(&self.buf);
        msg
    }
}

struct WireReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> WireReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn u32(&mut self) -> Result<u32> {
        if self.pos + 4 > self.data.len() {
            return Err(anyhow!("Truncated Wayland u32 field"));
        }
        let val = u32::from_ne_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(val)
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }

    fn fixed(&mut self) -> Result<f64> {
        Ok(f64::from(self.i32()?) / 256.0)
    }

    fn string(&mut self) -> Result<String> {
        let len = self.u32()? as usize;
        if len == 0 {
            return Ok(String::new());
        }
        let padded = (len + 3) & !3;
        if self.pos + padded > self.data.len() {
            return Err(anyhow!("Truncated Wayland string field"));
        }
        let raw = &self.data[self.pos..self.pos + len.saturating_sub(1)];
        self.pos += padded;
        Ok(String::from_utf8_lossy(raw).into_owned())
    }
}

pub fn resolve_wayland_socket() -> Result<PathBuf> {
    let display = std::env::var_os("WAYLAND_DISPLAY")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            anyhow!("WAYLAND_DISPLAY is not set; cannot start desktop click catcher.")
        })?;
    let display_path = PathBuf::from(&display);
    if display_path.is_absolute() {
        return Ok(display_path);
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| anyhow!("XDG_RUNTIME_DIR is not set; cannot locate Wayland socket."))?;
    Ok(PathBuf::from(runtime).join(display_path))
}

struct WaylandClient {
    fd: AsyncFd<StdUnixStream>,
    next_id: u32,
    free_ids: VecDeque<u32>,
    objects: HashMap<u32, ObjectKind>,
    recv_buf: Vec<u8>,

    registry_id: u32,
    sync_done: bool,

    compositor: Option<(u32, u32)>,    // (id, version)
    shm: Option<u32>,                  // id
    layer_shell: Option<(u32, u32)>,   // (id, version)
    viewporter: Option<u32>,           // id
    cursor_shape_manager: Option<u32>, // id
    shared_1x1_buffer: Option<u32>,    // used when viewporter is present

    outputs: HashMap<u32, OutputState>, // keyed by wl_output global_name
    surface_to_output: HashMap<u32, u32>, // wl_surface id -> output global_name
    seats: HashMap<u32, SeatState>,     // keyed by wl_seat global_name
    pointer_to_seat: HashMap<u32, u32>, // wl_pointer id -> seat global_name

    click_tx: mpsc::UnboundedSender<DesktopClick>,
}

impl WaylandClient {
    async fn connect(
        socket_path: &PathBuf,
        click_tx: mpsc::UnboundedSender<DesktopClick>,
    ) -> Result<Self> {
        let stream = StdUnixStream::connect(socket_path).with_context(|| {
            format!(
                "Failed to connect to Wayland display socket {}",
                socket_path.display()
            )
        })?;
        stream
            .set_nonblocking(true)
            .context("Failed to set Wayland socket nonblocking")?;
        // SAFETY: `stream` exclusively owns the connected Unix socket fd for the lifetime of `AsyncFd`.
        let fd = unsafe { AsyncFd::register(stream) }
            .context("Failed to register Wayland socket with tokio")?;

        let mut objects = HashMap::new();
        objects.insert(1, ObjectKind::Display);

        let mut client = Self {
            fd,
            next_id: 2,
            free_ids: VecDeque::new(),
            objects,
            recv_buf: Vec::with_capacity(4096),
            registry_id: 0,
            sync_done: false,
            compositor: None,
            shm: None,
            layer_shell: None,
            viewporter: None,
            cursor_shape_manager: None,
            shared_1x1_buffer: None,
            outputs: HashMap::new(),
            surface_to_output: HashMap::new(),
            seats: HashMap::new(),
            pointer_to_seat: HashMap::new(),
            click_tx,
        };

        let registry_id = client.alloc_id(ObjectKind::Registry);
        client.registry_id = registry_id;
        let mut w = WireWriter::new();
        w.u32(registry_id);
        client.send_msg(&w.finish(1, 1), None).await?; // wl_display::get_registry

        let sync_id = client.alloc_id(ObjectKind::SyncCallback);
        let mut w = WireWriter::new();
        w.u32(sync_id);
        client.send_msg(&w.finish(1, 0), None).await?; // wl_display::sync

        while !client.sync_done {
            client.read_and_dispatch().await?;
        }

        if client.compositor.is_none() {
            return Err(anyhow!(
                "Wayland compositor does not advertise wl_compositor."
            ));
        }
        if client.shm.is_none() {
            return Err(anyhow!("Wayland compositor does not advertise wl_shm."));
        }
        if client.layer_shell.is_none() {
            return Err(anyhow!(
                "Wayland compositor does not advertise zwlr_layer_shell_v1."
            ));
        }

        if client.viewporter.is_some() {
            let buf_id = client.create_transparent_shm_buffer(1, 1).await?;
            client.shared_1x1_buffer = Some(buf_id);
        }

        // Attach cursor shape devices to any pointers already created before initial sync.
        let seat_globals: Vec<u32> = client.seats.keys().copied().collect();
        for seat_global in seat_globals {
            client.ensure_cursor_shape_device(seat_global).await?;
        }

        // Create BOTTOM-layer click catchers for all initially connected outputs.
        let output_globals: Vec<u32> = client.outputs.keys().copied().collect();
        for output_global in output_globals {
            client.ensure_output_catcher(output_global).await?;
        }

        info!(
            outputs = client.outputs.len(),
            viewporter = client.viewporter.is_some(),
            cursor_shape = client.cursor_shape_manager.is_some(),
            "Wayland BOTTOM-layer desktop click catcher initialized"
        );

        Ok(client)
    }

    fn alloc_id(&mut self, kind: ObjectKind) -> u32 {
        let id = self.free_ids.pop_front().unwrap_or_else(|| {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            id
        });
        self.objects.insert(id, kind);
        id
    }

    async fn send_msg(&self, data: &[u8], attach_fd: Option<RawFd>) -> Result<()> {
        let mut offset = 0;
        let mut fd_to_send = attach_fd;

        while offset < data.len() {
            let mut guard = self.fd.writable().await?;
            let raw_fd = self.fd.get_ref().as_raw_fd();
            let res = guard.try_io(|_| send_with_optional_fd(raw_fd, &data[offset..], fd_to_send));
            match res {
                Ok(Ok(0)) => return Err(anyhow!("Wayland socket closed while writing")),
                Ok(Ok(n)) => {
                    offset += n;
                    fd_to_send = None;
                }
                Ok(Err(err)) => return Err(err.into()),
                Err(_would_block) => continue,
            }
        }
        Ok(())
    }

    async fn read_and_dispatch(&mut self) -> Result<()> {
        let mut chunk = [0u8; 4096];
        let n = loop {
            let mut guard = self.fd.readable().await?;
            let raw_fd = self.fd.get_ref().as_raw_fd();
            let res = guard.try_io(|_| recv_discarding_fds(raw_fd, &mut chunk));
            match res {
                Ok(Ok(n)) => break n,
                Ok(Err(err)) => return Err(err.into()),
                Err(_would_block) => continue,
            }
        };

        if n == 0 {
            return Err(anyhow!("Wayland display connection closed"));
        }

        self.recv_buf.extend_from_slice(&chunk[..n]);

        loop {
            if self.recv_buf.len() < 8 {
                break;
            }
            let obj_id = u32::from_ne_bytes(self.recv_buf[0..4].try_into().unwrap());
            let word1 = u32::from_ne_bytes(self.recv_buf[4..8].try_into().unwrap());
            let size = (word1 >> 16) as usize;
            let opcode = (word1 & 0xffff) as u16;
            if size < 8 || size % 4 != 0 {
                return Err(anyhow!(
                    "Malformed Wayland message header: obj={obj_id} opcode={opcode} size={size}"
                ));
            }
            if self.recv_buf.len() < size {
                break;
            }
            let payload = self.recv_buf[8..size].to_vec();
            self.recv_buf.drain(..size);
            self.dispatch_event(obj_id, opcode, &payload).await?;
        }
        Ok(())
    }

    async fn dispatch_event(&mut self, obj_id: u32, opcode: u16, payload: &[u8]) -> Result<()> {
        let Some(kind) = self.objects.get(&obj_id).copied() else {
            debug!(
                obj_id,
                opcode, "Ignoring event for unknown/destroyed Wayland object"
            );
            return Ok(());
        };

        let mut r = WireReader::new(payload);
        match (kind, opcode) {
            // wl_display::error(object_id, code, message)
            (ObjectKind::Display, 0) => {
                let err_obj = r.u32()?;
                let code = r.u32()?;
                let msg = r.string()?;
                return Err(anyhow!(
                    "Wayland protocol error on object {err_obj} (code {code}): {msg}"
                ));
            }
            // wl_display::delete_id(id)
            (ObjectKind::Display, 1) => {
                let id = r.u32()?;
                self.objects.remove(&id);
                self.free_ids.push_back(id);
            }
            // wl_callback::done(callback_data)
            (ObjectKind::SyncCallback, 0) => {
                let _ = r.u32()?;
                self.sync_done = true;
            }
            // wl_registry::global(name, interface, version)
            (ObjectKind::Registry, 0) => {
                let name = r.u32()?;
                let interface = r.string()?;
                let version = r.u32()?;
                self.handle_global(name, &interface, version).await?;
            }
            // wl_registry::global_remove(name)
            (ObjectKind::Registry, 1) => {
                let name = r.u32()?;
                self.handle_global_remove(name).await?;
            }
            // wl_output::name(name)
            (ObjectKind::Output { global_name }, 4) => {
                let name = r.string()?;
                if let Some(output) = self.outputs.get_mut(&global_name) {
                    debug!(global_name, output = %name, "Discovered Wayland output name");
                    output.name = Some(name);
                }
            }
            // zwlr_layer_surface_v1::configure(serial, width, height)
            (ObjectKind::LayerSurface { output_global }, 0) => {
                let serial = r.u32()?;
                let width = r.u32()?;
                let height = r.u32()?;
                self.handle_layer_configure(output_global, serial, width, height)
                    .await?;
            }
            // zwlr_layer_surface_v1::closed()
            (ObjectKind::LayerSurface { output_global }, 1) => {
                debug!(output_global, "Layer surface closed by compositor");
                self.destroy_output_catcher(output_global).await?;
            }
            // wl_seat::capabilities(caps)
            (ObjectKind::Seat { global_name }, 0) => {
                let caps = r.u32()?;
                self.handle_seat_capabilities(global_name, caps).await?;
            }
            // wl_pointer::enter(serial, surface, surface_x, surface_y)
            (ObjectKind::Pointer { seat_global }, 0) => {
                let serial = r.u32()?;
                let surface_id = r.u32()?;
                let sx = r.fixed()?;
                let sy = r.fixed()?;
                let shape_dev = if let Some(seat) = self.seats.get_mut(&seat_global) {
                    seat.focused_surface = Some(surface_id);
                    seat.surface_x = sx;
                    seat.surface_y = sy;
                    seat.cursor_shape_device_id
                } else {
                    None
                };
                if let Some(dev_id) = shape_dev {
                    // wp_cursor_shape_device_v1::set_shape(serial, default=1)
                    let mut w = WireWriter::new();
                    w.u32(serial);
                    w.u32(CURSOR_SHAPE_DEFAULT);
                    self.send_msg(&w.finish(dev_id, 1), None).await?;
                }
            }
            // wl_pointer::leave(serial, surface)
            (ObjectKind::Pointer { seat_global }, 1) => {
                let _serial = r.u32()?;
                let surface_id = r.u32()?;
                if let Some(seat) = self.seats.get_mut(&seat_global) {
                    if seat.focused_surface == Some(surface_id) {
                        seat.focused_surface = None;
                    }
                }
            }
            // wl_pointer::motion(time, surface_x, surface_y)
            (ObjectKind::Pointer { seat_global }, 2) => {
                let _time = r.u32()?;
                let sx = r.fixed()?;
                let sy = r.fixed()?;
                if let Some(seat) = self.seats.get_mut(&seat_global) {
                    seat.surface_x = sx;
                    seat.surface_y = sy;
                }
            }
            // wl_pointer::button(serial, time, button, state)
            (ObjectKind::Pointer { seat_global }, 3) => {
                let _serial = r.u32()?;
                let _time = r.u32()?;
                let button = r.u32()?;
                let state = r.u32()?;
                if state == POINTER_BUTTON_PRESSED {
                    if let Some(seat) = self.seats.get(&seat_global) {
                        if let Some(surface_id) = seat.focused_surface {
                            if let Some(&output_global) = self.surface_to_output.get(&surface_id) {
                                if let Some(output) = self.outputs.get(&output_global) {
                                    let (w, h) = output
                                        .catcher
                                        .as_ref()
                                        .map(|c| (c.width, c.height))
                                        .unwrap_or((0, 0));
                                    let click = DesktopClick {
                                        button,
                                        x: seat.surface_x.round() as i32,
                                        y: seat.surface_y.round() as i32,
                                        output_name: output.name.clone(),
                                        surface_width: w,
                                        surface_height: h,
                                    };
                                    let _ = self.click_tx.send(click);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn bind_global(
        &mut self,
        name: u32,
        interface: &str,
        version: u32,
        kind: ObjectKind,
    ) -> Result<u32> {
        let id = self.alloc_id(kind);
        let mut w = WireWriter::new();
        w.u32(name);
        w.string(interface);
        w.u32(version);
        w.u32(id);
        self.send_msg(&w.finish(self.registry_id, 0), None).await?; // wl_registry::bind
        Ok(id)
    }

    async fn handle_global(&mut self, name: u32, interface: &str, version: u32) -> Result<()> {
        match interface {
            "wl_compositor" if self.compositor.is_none() => {
                let v = version.min(4);
                let id = self
                    .bind_global(name, interface, v, ObjectKind::Compositor)
                    .await?;
                self.compositor = Some((id, v));
            }
            "wl_shm" if self.shm.is_none() => {
                let id = self
                    .bind_global(name, interface, 1, ObjectKind::Shm)
                    .await?;
                self.shm = Some(id);
            }
            "zwlr_layer_shell_v1" if self.layer_shell.is_none() => {
                let v = version.min(4);
                let id = self
                    .bind_global(name, interface, v, ObjectKind::LayerShell)
                    .await?;
                self.layer_shell = Some((id, v));
            }
            "wp_viewporter" if self.viewporter.is_none() => {
                let id = self
                    .bind_global(name, interface, 1, ObjectKind::Viewporter)
                    .await?;
                self.viewporter = Some(id);
            }
            "wp_cursor_shape_manager_v1" if self.cursor_shape_manager.is_none() => {
                let id = self
                    .bind_global(name, interface, 1, ObjectKind::CursorShapeManager)
                    .await?;
                self.cursor_shape_manager = Some(id);
            }
            "wl_seat" => {
                let v = version.min(5);
                let seat_id = self
                    .bind_global(name, interface, v, ObjectKind::Seat { global_name: name })
                    .await?;
                self.seats.insert(
                    name,
                    SeatState {
                        seat_id,
                        version: v,
                        pointer_id: None,
                        cursor_shape_device_id: None,
                        focused_surface: None,
                        surface_x: 0.0,
                        surface_y: 0.0,
                    },
                );
            }
            "wl_output" => {
                let v = version.min(4);
                let output_id = self
                    .bind_global(name, interface, v, ObjectKind::Output { global_name: name })
                    .await?;
                self.outputs.insert(
                    name,
                    OutputState {
                        output_id,
                        version: v,
                        name: None,
                        catcher: None,
                    },
                );
                if self.sync_done {
                    info!(
                        global_name = name,
                        "Wayland output hotplugged; adding click catcher"
                    );
                    self.ensure_output_catcher(name).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_global_remove(&mut self, name: u32) -> Result<()> {
        if self.outputs.contains_key(&name) {
            info!(
                global_name = name,
                "Wayland output removed; destroying click catcher"
            );
            self.destroy_output_catcher(name).await?;
            if let Some(output) = self.outputs.remove(&name) {
                if output.version >= 3 {
                    // wl_output::release (opcode 0)
                    let w = WireWriter::new();
                    self.send_msg(&w.finish(output.output_id, 0), None).await?;
                }
            }
        } else if let Some(seat) = self.seats.remove(&name) {
            if let Some(dev_id) = seat.cursor_shape_device_id {
                let w = WireWriter::new();
                self.send_msg(&w.finish(dev_id, 0), None).await?;
            }
            if let Some(ptr_id) = seat.pointer_id {
                self.pointer_to_seat.remove(&ptr_id);
                if seat.version >= 3 {
                    // wl_pointer::release (opcode 1)
                    let w = WireWriter::new();
                    self.send_msg(&w.finish(ptr_id, 1), None).await?;
                }
            }
            if seat.version >= 5 {
                // wl_seat::release (opcode 3)
                let w = WireWriter::new();
                self.send_msg(&w.finish(seat.seat_id, 3), None).await?;
            }
        }
        Ok(())
    }

    async fn handle_seat_capabilities(&mut self, seat_global: u32, caps: u32) -> Result<()> {
        let has_pointer = (caps & SEAT_CAPABILITY_POINTER) != 0;
        let (seat_id, seat_version, existing_ptr, existing_shape_dev) =
            match self.seats.get(&seat_global) {
                Some(s) => (s.seat_id, s.version, s.pointer_id, s.cursor_shape_device_id),
                None => return Ok(()),
            };

        if has_pointer && existing_ptr.is_none() {
            let ptr_id = self.alloc_id(ObjectKind::Pointer { seat_global });
            let mut w = WireWriter::new();
            w.u32(ptr_id);
            self.send_msg(&w.finish(seat_id, 0), None).await?; // wl_seat::get_pointer
            if let Some(seat) = self.seats.get_mut(&seat_global) {
                seat.pointer_id = Some(ptr_id);
            }
            self.pointer_to_seat.insert(ptr_id, seat_global);
            self.ensure_cursor_shape_device(seat_global).await?;
        } else if !has_pointer {
            if let Some(dev_id) = existing_shape_dev {
                let w = WireWriter::new();
                self.send_msg(&w.finish(dev_id, 0), None).await?;
            }
            if let Some(ptr_id) = existing_ptr {
                self.pointer_to_seat.remove(&ptr_id);
                if seat_version >= 3 {
                    let w = WireWriter::new();
                    self.send_msg(&w.finish(ptr_id, 1), None).await?; // wl_pointer::release
                }
            }
            if let Some(seat) = self.seats.get_mut(&seat_global) {
                seat.pointer_id = None;
                seat.cursor_shape_device_id = None;
                seat.focused_surface = None;
            }
        }
        Ok(())
    }

    async fn ensure_cursor_shape_device(&mut self, seat_global: u32) -> Result<()> {
        let Some(mgr_id) = self.cursor_shape_manager else {
            return Ok(());
        };
        let Some(ptr_id) = self.seats.get(&seat_global).and_then(|s| {
            if s.cursor_shape_device_id.is_none() {
                s.pointer_id
            } else {
                None
            }
        }) else {
            return Ok(());
        };

        let dev_id = self.alloc_id(ObjectKind::CursorShapeDevice);
        let mut w = WireWriter::new();
        w.u32(dev_id);
        w.u32(ptr_id);
        self.send_msg(&w.finish(mgr_id, 1), None).await?; // wp_cursor_shape_manager_v1::get_pointer
        if let Some(seat) = self.seats.get_mut(&seat_global) {
            seat.cursor_shape_device_id = Some(dev_id);
        }
        Ok(())
    }

    async fn ensure_output_catcher(&mut self, output_global: u32) -> Result<()> {
        let Some((compositor_id, _)) = self.compositor else {
            return Ok(());
        };
        let Some((layer_shell_id, _)) = self.layer_shell else {
            return Ok(());
        };
        let output_id = match self.outputs.get(&output_global) {
            Some(o) if o.catcher.is_none() => o.output_id,
            _ => return Ok(()),
        };

        let surface_id = self.alloc_id(ObjectKind::Surface { output_global });
        let mut w = WireWriter::new();
        w.u32(surface_id);
        self.send_msg(&w.finish(compositor_id, 0), None).await?; // wl_compositor::create_surface

        let viewport_id = if let Some(vp_mgr) = self.viewporter {
            let vp_id = self.alloc_id(ObjectKind::Viewport);
            let mut w = WireWriter::new();
            w.u32(vp_id);
            w.u32(surface_id);
            self.send_msg(&w.finish(vp_mgr, 1), None).await?; // wp_viewporter::get_viewport
            Some(vp_id)
        } else {
            None
        };

        let layer_surface_id = self.alloc_id(ObjectKind::LayerSurface { output_global });
        let mut w = WireWriter::new();
        w.u32(layer_surface_id);
        w.u32(surface_id);
        w.u32(output_id);
        w.u32(LAYER_BOTTOM);
        w.string(CATCHER_NAMESPACE);
        self.send_msg(&w.finish(layer_shell_id, 0), None).await?; // zwlr_layer_shell_v1::get_layer_surface

        // zwlr_layer_surface_v1::set_size(0, 0)
        let mut w = WireWriter::new();
        w.u32(0);
        w.u32(0);
        self.send_msg(&w.finish(layer_surface_id, 0), None).await?;

        // zwlr_layer_surface_v1::set_anchor(TOP | BOTTOM | LEFT | RIGHT)
        let mut w = WireWriter::new();
        w.u32(ANCHOR_ALL);
        self.send_msg(&w.finish(layer_surface_id, 1), None).await?;

        // zwlr_layer_surface_v1::set_exclusive_zone(-1)
        let mut w = WireWriter::new();
        w.i32(-1);
        self.send_msg(&w.finish(layer_surface_id, 2), None).await?;

        // zwlr_layer_surface_v1::set_keyboard_interactivity(NONE)
        let mut w = WireWriter::new();
        w.u32(KEYBOARD_INTERACTIVITY_NONE);
        self.send_msg(&w.finish(layer_surface_id, 4), None).await?;

        // wl_surface::set_opaque_region(null)
        let mut w = WireWriter::new();
        w.u32(0);
        self.send_msg(&w.finish(surface_id, 4), None).await?;

        // Initial bufferless commit required by wlr-layer-shell before configure
        let w = WireWriter::new();
        self.send_msg(&w.finish(surface_id, 6), None).await?; // wl_surface::commit

        self.surface_to_output.insert(surface_id, output_global);
        if let Some(output) = self.outputs.get_mut(&output_global) {
            output.catcher = Some(CatcherSurface {
                surface_id,
                layer_surface_id,
                viewport_id,
                own_buffer_id: None,
                width: 0,
                height: 0,
            });
        }
        Ok(())
    }

    async fn destroy_output_catcher(&mut self, output_global: u32) -> Result<()> {
        let catcher = match self.outputs.get_mut(&output_global) {
            Some(output) => output.catcher.take(),
            None => None,
        };
        let Some(catcher) = catcher else {
            return Ok(());
        };

        self.surface_to_output.remove(&catcher.surface_id);
        for seat in self.seats.values_mut() {
            if seat.focused_surface == Some(catcher.surface_id) {
                seat.focused_surface = None;
            }
        }

        // zwlr_layer_surface_v1::destroy (opcode 7)
        let w = WireWriter::new();
        self.send_msg(&w.finish(catcher.layer_surface_id, 7), None)
            .await?;

        if let Some(vp_id) = catcher.viewport_id {
            // wp_viewport::destroy (opcode 0)
            let w = WireWriter::new();
            self.send_msg(&w.finish(vp_id, 0), None).await?;
        }

        if let Some(buf_id) = catcher.own_buffer_id {
            // wl_buffer::destroy (opcode 0)
            let w = WireWriter::new();
            self.send_msg(&w.finish(buf_id, 0), None).await?;
        }

        // wl_surface::destroy (opcode 0)
        let w = WireWriter::new();
        self.send_msg(&w.finish(catcher.surface_id, 0), None)
            .await?;
        Ok(())
    }

    async fn handle_layer_configure(
        &mut self,
        output_global: u32,
        serial: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let (surface_id, layer_surface_id, viewport_id, prev_w, prev_h, prev_own_buf) = match self
            .outputs
            .get(&output_global)
            .and_then(|o| o.catcher.as_ref())
        {
            Some(c) => (
                c.surface_id,
                c.layer_surface_id,
                c.viewport_id,
                c.width,
                c.height,
                c.own_buffer_id,
            ),
            None => return Ok(()),
        };

        // zwlr_layer_surface_v1::ack_configure (opcode 6)
        let mut w = WireWriter::new();
        w.u32(serial);
        self.send_msg(&w.finish(layer_surface_id, 6), None).await?;

        let width = width.max(1);
        let height = height.max(1);

        let buffer_id =
            if let (Some(vp_id), Some(shared_buf)) = (viewport_id, self.shared_1x1_buffer) {
                // wp_viewport::set_destination(width, height) (opcode 2)
                let mut w = WireWriter::new();
                w.i32(width as i32);
                w.i32(height as i32);
                self.send_msg(&w.finish(vp_id, 2), None).await?;
                shared_buf
            } else if prev_w == width && prev_h == height && prev_own_buf.is_some() {
                prev_own_buf.unwrap()
            } else {
                let new_buf = self.create_transparent_shm_buffer(width, height).await?;
                if let Some(old_buf) = prev_own_buf {
                    let w = WireWriter::new();
                    self.send_msg(&w.finish(old_buf, 0), None).await?;
                }
                if let Some(catcher) = self
                    .outputs
                    .get_mut(&output_global)
                    .and_then(|o| o.catcher.as_mut())
                {
                    catcher.own_buffer_id = Some(new_buf);
                }
                new_buf
            };

        if let Some(catcher) = self
            .outputs
            .get_mut(&output_global)
            .and_then(|o| o.catcher.as_mut())
        {
            catcher.width = width;
            catcher.height = height;
        }

        // wl_surface::attach(buffer, 0, 0) (opcode 1)
        let mut w = WireWriter::new();
        w.u32(buffer_id);
        w.i32(0);
        w.i32(0);
        self.send_msg(&w.finish(surface_id, 1), None).await?;

        // wl_surface::damage(0, 0, width, height) (opcode 2)
        let mut w = WireWriter::new();
        w.i32(0);
        w.i32(0);
        w.i32(width as i32);
        w.i32(height as i32);
        self.send_msg(&w.finish(surface_id, 2), None).await?;

        // wl_surface::commit() (opcode 6)
        let w = WireWriter::new();
        self.send_msg(&w.finish(surface_id, 6), None).await?;

        debug!(
            output_global,
            width, height, "Configured transparent BOTTOM-layer catcher surface"
        );
        Ok(())
    }

    async fn create_transparent_shm_buffer(&mut self, width: u32, height: u32) -> Result<u32> {
        let shm_id = self.shm.ok_or_else(|| anyhow!("wl_shm not bound"))?;
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| anyhow!("SHM stride overflow for width {width}"))?;
        let size = stride
            .checked_mul(height)
            .ok_or_else(|| anyhow!("SHM size overflow for {width}x{height}"))?;
        let size_i32 =
            i32::try_from(size).map_err(|_| anyhow!("SHM buffer size exceeds i32::MAX: {size}"))?;

        let memfd = create_zeroed_shm_fd(size as libc::off_t)?;

        let pool_id = self.alloc_id(ObjectKind::ShmPool);
        let mut w = WireWriter::new();
        w.u32(pool_id);
        w.i32(size_i32);
        // wl_shm::create_pool (opcode 0) with SCM_RIGHTS fd
        self.send_msg(&w.finish(shm_id, 0), Some(memfd.as_raw_fd()))
            .await?;

        let buf_id = self.alloc_id(ObjectKind::Buffer);
        let mut w = WireWriter::new();
        w.u32(buf_id);
        w.i32(0); // offset
        w.i32(width as i32);
        w.i32(height as i32);
        w.i32(stride as i32);
        w.u32(WL_SHM_FORMAT_ARGB8888);
        // wl_shm_pool::create_buffer (opcode 0)
        self.send_msg(&w.finish(pool_id, 0), None).await?;

        // wl_shm_pool::destroy (opcode 1)
        let w = WireWriter::new();
        self.send_msg(&w.finish(pool_id, 1), None).await?;

        drop(memfd);
        Ok(buf_id)
    }

    async fn run(mut self, mut shutdown: watch::Receiver<bool>) -> Result<()> {
        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                res = self.read_and_dispatch() => {
                    res?;
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Runs the native Wayland BOTTOM-layer desktop click catcher on the given socket
/// until shutdown is signaled or the Wayland connection ends.
pub async fn run_catcher_on_socket(
    socket_path: PathBuf,
    click_tx: mpsc::UnboundedSender<DesktopClick>,
    shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let client = WaylandClient::connect(&socket_path, click_tx).await?;
    client.run(shutdown).await
}

pub async fn run_catcher(
    click_tx: mpsc::UnboundedSender<DesktopClick>,
    shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let socket_path = resolve_wayland_socket()?;
    run_catcher_on_socket(socket_path, click_tx, shutdown).await
}

fn create_zeroed_shm_fd(size: libc::off_t) -> Result<OwnedFd> {
    let name = CString::new("fuzzywalls-shm").unwrap();
    let raw_fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return Err(io::Error::last_os_error()).context("memfd_create failed");
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let rc = unsafe { libc::ftruncate(fd.as_raw_fd(), size) };
    if rc != 0 {
        return Err(io::Error::last_os_error()).context("ftruncate failed for SHM buffer");
    }
    Ok(fd)
}

fn send_with_optional_fd(
    sock_fd: RawFd,
    data: &[u8],
    attach_fd: Option<RawFd>,
) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: data.as_ptr() as *mut libc::c_void,
        iov_len: data.len(),
    };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;

    let mut cmsg_space = [0u8; 64];
    if let Some(fd_val) = attach_fd {
        let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) } as usize;
        assert!(space <= cmsg_space.len());
        msg.msg_control = cmsg_space.as_mut_ptr() as *mut libc::c_void;
        msg.msg_controllen = space as _;
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
            std::ptr::copy_nonoverlapping(
                &fd_val as *const RawFd as *const u8,
                libc::CMSG_DATA(cmsg),
                std::mem::size_of::<RawFd>(),
            );
        }
    }

    let n = unsafe { libc::sendmsg(sock_fd, &msg, libc::MSG_NOSIGNAL) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn recv_discarding_fds(sock_fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr() as *mut libc::c_void,
        iov_len: buf.len(),
    };
    let mut cmsg_space = [0u8; 512];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_space.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = cmsg_space.len() as _;

    let n = unsafe { libc::recvmsg(sock_fd, &mut msg, libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }

    // Close any unexpected SCM_RIGHTS file descriptors so we never leak them.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data_ptr = libc::CMSG_DATA(cmsg);
                let header_len = libc::CMSG_LEN(0) as usize;
                let total_len = (*cmsg).cmsg_len as usize;
                if total_len > header_len {
                    let count = (total_len - header_len) / std::mem::size_of::<RawFd>();
                    for i in 0..count {
                        let mut fd: RawFd = -1;
                        std::ptr::copy_nonoverlapping(
                            data_ptr.add(i * std::mem::size_of::<RawFd>()),
                            &mut fd as *mut RawFd as *mut u8,
                            std::mem::size_of::<RawFd>(),
                        );
                        if fd >= 0 {
                            let _ = libc::close(fd);
                        }
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }

    Ok(n as usize)
}
