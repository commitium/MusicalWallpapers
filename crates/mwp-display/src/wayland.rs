//! Background surfaces through wlr-layer-shell.
//!
//! Hyprland and other wlroots compositors expose `zwlr_layer_shell_v1`. Each
//! monitor gets a background layer anchored to every edge. Frames are copied
//! into an XRGB8888 shared-memory buffer. The client does not take keyboard
//! focus.
//!
//! Fullscreen detection uses `zwlr_foreign_toplevel_manager_v1` when the
//! compositor offers it, and Hyprland's IPC socket when that is present.

use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::{AsFd, FromRawFd};
use std::os::unix::io::AsRawFd;

use asciilarp::{place_on_canvas, Raster, Rgb};
use memmap2::MmapMut;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{
        Anchor, Event as LayerEvent, KeyboardInteractivity, ZwlrLayerSurfaceV1,
    },
};

use super::hypr::{hyprland_socket_path, query_hyprland_fullscreen};
use super::{Error, Wallpaper};

pub struct WaylandBackend {
    queue: EventQueue<App>,
    app: App,
    background: Rgb,
    hidden: bool,
    fd: std::os::fd::RawFd,
}

impl WaylandBackend {
    pub fn connect(background: Rgb) -> Result<Self, Error> {
        let conn = Connection::connect_to_env().map_err(|err| {
            Error::Backend(format!(
                "Wayland connection failed ({err}). WAYLAND_DISPLAY must point at a compositor that offers zwlr_layer_shell_v1"
            ))
        })?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut app = App::default();
        queue.roundtrip(&mut app).map_err(werr)?;
        if app.layer_shell.is_none() || app.compositor.is_none() || app.shm.is_none() {
            return Err(Error::Backend(
                "compositor does not offer zwlr_layer_shell_v1 (Hyprland and wlroots compositors do)"
                    .into(),
            ));
        }
        app.ensure_surfaces(&qh);
        queue.roundtrip(&mut app).map_err(werr)?;
        queue.roundtrip(&mut app).map_err(werr)?;
        let fd = conn.backend().poll_fd().as_raw_fd();
        Ok(Self {
            queue,
            app,
            background,
            hidden: false,
            fd,
        })
    }
}

impl Wallpaper for WaylandBackend {
    fn name(&self) -> &'static str {
        "wayland"
    }

    fn monitor_count(&self) -> usize {
        self.app.configured_count()
    }

    fn present(&mut self, raster: &Raster) -> Result<(), Error> {
        if self.hidden {
            self.hidden = false;
            let qh = self.queue.handle();
            self.app.ensure_surfaces(&qh);
        }
        self.pump()?;
        let qh = self.queue.handle();
        self.app.draw(raster, self.background, &qh)?;
        self.queue.flush().map_err(werr)?;
        Ok(())
    }

    fn fullscreen(&mut self) -> Result<bool, Error> {
        self.pump()?;
        if self.app.fullscreen {
            return Ok(true);
        }
        if let Some(path) = hyprland_socket_path() {
            if path.exists() {
                return query_hyprland_fullscreen(&path);
            }
        }
        Ok(false)
    }

    fn poll_fd(&self) -> Option<std::os::fd::RawFd> {
        Some(self.fd)
    }

    fn dispatch(&mut self) -> Result<(), Error> {
        self.pump()
    }

    fn hide(&mut self) -> Result<(), Error> {
        self.app.destroy_surfaces();
        self.hidden = true;
        self.queue.flush().map_err(werr)?;
        Ok(())
    }

    fn canvas_size(&self) -> Option<(u32, u32)> {
        self.app
            .surfaces
            .iter()
            .find(|surface| surface.configured && !surface.closed)
            .map(|surface| {
                (
                    surface.logical_w.max(0) as u32,
                    surface.logical_h.max(0) as u32,
                )
            })
    }
}

impl WaylandBackend {
    fn pump(&mut self) -> Result<(), Error> {
        self.queue.dispatch_pending(&mut self.app).map_err(werr)?;
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(err))
                    if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => return Err(werr(err)),
            }
        }
        self.queue.dispatch_pending(&mut self.app).map_err(werr)?;
        let qh = self.queue.handle();
        self.app.ensure_surfaces(&qh);
        self.queue.flush().map_err(werr)?;
        Ok(())
    }
}

fn werr(err: impl std::fmt::Display) -> Error {
    Error::Backend(err.to_string())
}

struct OutputSlot {
    global: u32,
    output: wl_output::WlOutput,
    scale: i32,
    gone: bool,
}

struct BufferSlot {
    buffer: wl_buffer::WlBuffer,
    mmap: MmapMut,
    width: i32,
    height: i32,
    busy: bool,
    _file: File,
}

struct SurfaceSlot {
    id: u64,
    output_global: u32,
    surface: wl_surface::WlSurface,
    layer: ZwlrLayerSurfaceV1,
    logical_w: i32,
    logical_h: i32,
    scale: i32,
    configured: bool,
    buffers: [Option<BufferSlot>; 2],
    closed: bool,
}

#[derive(Default)]
struct App {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    layer_shell: Option<ZwlrLayerShellV1>,
    toplevel_manager: Option<ZwlrForeignToplevelManagerV1>,
    outputs: Vec<OutputSlot>,
    surfaces: Vec<SurfaceSlot>,
    toplevel_fullscreen: std::collections::HashMap<usize, bool>,
    next_surface: u64,
    fullscreen: bool,
}

impl App {
    fn configured_count(&self) -> usize {
        self.surfaces
            .iter()
            .filter(|surface| surface.configured && !surface.closed)
            .count()
    }

    fn ensure_surfaces(&mut self, qh: &QueueHandle<App>) {
        let Some(compositor) = self.compositor.clone() else {
            return;
        };
        let Some(shell) = self.layer_shell.clone() else {
            return;
        };
        let outputs: Vec<(u32, wl_output::WlOutput, i32)> = self
            .outputs
            .iter()
            .filter(|output| !output.gone)
            .map(|output| (output.global, output.output.clone(), output.scale))
            .collect();
        for (global, output, scale) in outputs {
            let exists = self
                .surfaces
                .iter()
                .any(|surface| surface.output_global == global && !surface.closed);
            if exists {
                continue;
            }
            let id = self.next_surface;
            self.next_surface += 1;
            let surface = compositor.create_surface(qh, ());
            let layer = shell.get_layer_surface(
                &surface,
                Some(&output),
                Layer::Background,
                "musicalwallpapers".to_string(),
                qh,
                id,
            );
            layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.set_size(0, 0);
            if scale > 1 {
                surface.set_buffer_scale(scale);
            }
            surface.commit();
            self.surfaces.push(SurfaceSlot {
                id,
                output_global: global,
                surface,
                layer,
                logical_w: 0,
                logical_h: 0,
                scale: scale.max(1),
                configured: false,
                buffers: [None, None],
                closed: false,
            });
        }
    }

    fn on_configure(&mut self, id: u64, width: i32, height: i32, qh: &QueueHandle<App>) {
        let Some(slot_index) = self.surfaces.iter().position(|surface| surface.id == id) else {
            return;
        };
        if width <= 0 || height <= 0 {
            return;
        }
        let scale = self.surfaces[slot_index].scale.max(1);
        self.surfaces[slot_index].logical_w = width;
        self.surfaces[slot_index].logical_h = height;
        self.surfaces[slot_index].configured = true;
        if self.surfaces[slot_index].buffers[0].is_none() {
            let pixel_w = width.saturating_mul(scale);
            let pixel_h = height.saturating_mul(scale);
            if let Ok(buffer) = allocate_buffer(self.shm.as_ref(), pixel_w, pixel_h, id, 0, qh) {
                let surface = self.surfaces[slot_index].surface.clone();
                surface.attach(Some(&buffer.buffer), 0, 0);
                surface.damage_buffer(0, 0, pixel_w, pixel_h);
                surface.commit();
                let slot = &mut self.surfaces[slot_index];
                if let Some(buf) = slot.buffers[0].as_mut() {
                    let _ = buf;
                }
                slot.buffers[0] = Some(buffer);
                if let Some(buf) = slot.buffers[0].as_mut() {
                    buf.busy = true;
                }
            }
        }
    }

    fn draw(
        &mut self,
        raster: &Raster,
        background: Rgb,
        qh: &QueueHandle<App>,
    ) -> Result<(), Error> {
        let jobs: Vec<(usize, i32, i32)> = self
            .surfaces
            .iter()
            .enumerate()
            .filter(|(_, surface)| surface.configured && !surface.closed)
            .map(|(index, surface)| {
                (
                    index,
                    surface.logical_w.saturating_mul(surface.scale.max(1)),
                    surface.logical_h.saturating_mul(surface.scale.max(1)),
                )
            })
            .collect();
        for (index, pixel_w, pixel_h) in jobs {
            if pixel_w <= 0 || pixel_h <= 0 {
                continue;
            }
            let placed = place_on_canvas(raster, pixel_w as u32, pixel_h as u32, background)?;
            let slot = self.surfaces[index].buffers.iter().position(|buf| {
                buf.as_ref()
                    .map(|buf| !buf.busy && buf.width == pixel_w && buf.height == pixel_h)
                    .unwrap_or(false)
            });
            let slot = if let Some(slot) = slot {
                slot
            } else if let Some(free) = self.surfaces[index]
                .buffers
                .iter()
                .position(|buf| buf.as_ref().map(|buf| !buf.busy).unwrap_or(true))
            {
                let id = self.surfaces[index].id;
                let shm = self.shm.clone();
                match allocate_buffer(shm.as_ref(), pixel_w, pixel_h, id, free, qh) {
                    Ok(buffer) => {
                        self.surfaces[index].buffers[free] = Some(buffer);
                        free
                    }
                    Err(_) => continue,
                }
            } else {
                continue;
            };
            let surface = self.surfaces[index].surface.clone();
            let Some(buffer) = self.surfaces[index].buffers[slot].as_mut() else {
                continue;
            };
            write_xrgb(&mut buffer.mmap, &placed.rgb, pixel_w, pixel_h);
            let wl_buffer = buffer.buffer.clone();
            buffer.busy = true;
            surface.attach(Some(&wl_buffer), 0, 0);
            surface.damage_buffer(0, 0, pixel_w, pixel_h);
            surface.commit();
        }
        Ok(())
    }

    fn destroy_surfaces(&mut self) {
        for surface in &self.surfaces {
            if !surface.closed {
                surface.layer.destroy();
                surface.surface.destroy();
            }
        }
        self.surfaces.clear();
    }

    fn recompute_fullscreen(&mut self) {
        self.fullscreen = self.toplevel_fullscreen.values().any(|flag| *flag);
    }
}

#[derive(Clone, Copy)]
struct BufferToken {
    surface_id: u64,
    slot: usize,
}

fn allocate_buffer(
    shm: Option<&wl_shm::WlShm>,
    width: i32,
    height: i32,
    surface_id: u64,
    slot: usize,
    qh: &QueueHandle<App>,
) -> Result<BufferSlot, Error> {
    let shm = shm.ok_or_else(|| Error::Backend("wl_shm is missing".into()))?;
    let stride = width
        .checked_mul(4)
        .ok_or_else(|| Error::Backend("buffer stride overflow".into()))?;
    let size = stride
        .checked_mul(height)
        .ok_or_else(|| Error::Backend("buffer size overflow".into()))?;
    if size <= 0 {
        return Err(Error::Backend("buffer size is empty".into()));
    }
    let fd = unsafe { libc::memfd_create(c"mwp-shm".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }
    let file = unsafe { File::from_raw_fd(fd) };
    file.set_len(size as u64)?;
    let pool = shm.create_pool(file.as_fd(), size, qh, ());
    let buffer = pool.create_buffer(
        0,
        width,
        height,
        stride,
        wl_shm::Format::Xrgb8888,
        qh,
        BufferToken { surface_id, slot },
    );
    pool.destroy();
    let mmap = unsafe { MmapMut::map_mut(&file) }.map_err(Error::Io)?;
    Ok(BufferSlot {
        buffer,
        mmap,
        width,
        height,
        busy: false,
        _file: file,
    })
}

fn write_xrgb(mmap: &mut MmapMut, rgb: &[u8], width: i32, height: i32) {
    let pixels = (width as usize).saturating_mul(height as usize);
    for index in 0..pixels {
        let s = index * 3;
        let d = index * 4;
        if s + 2 >= rgb.len() || d + 3 >= mmap.len() {
            break;
        }
        mmap[d] = rgb[s + 2];
        mmap[d + 1] = rgb[s + 1];
        mmap[d + 2] = rgb[s];
        mmap[d + 3] = 0;
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "zwlr_foreign_toplevel_manager_v1" => {
                    state.toplevel_manager = Some(registry.bind(name, version.min(3), qh, ()));
                }
                "wl_output" => {
                    let output = registry.bind(name, version.min(2), qh, name);
                    state.outputs.push(OutputSlot {
                        global: name,
                        output,
                        scale: 1,
                        gone: false,
                    });
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(output) = state
                    .outputs
                    .iter_mut()
                    .find(|output| output.global == name)
                {
                    output.gone = true;
                }
                for surface in &mut state.surfaces {
                    if surface.output_global == name && !surface.closed {
                        surface.layer.destroy();
                        surface.surface.destroy();
                        surface.closed = true;
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, BufferToken> for App {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        data: &BufferToken,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(surface) = state
                .surfaces
                .iter_mut()
                .find(|surface| surface.id == data.surface_id)
            {
                if let Some(Some(buffer)) = surface.buffers.get_mut(data.slot) {
                    buffer.busy = false;
                }
            }
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, u32> for App {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        data: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state
            .outputs
            .iter_mut()
            .find(|output| output.global == *data)
        else {
            return;
        };
        if let wl_output::Event::Scale { factor } = event {
            output.scale = factor.max(1);
        }
    }
}

impl Dispatch<ZwlrLayerShellV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u64> for App {
    fn event(
        state: &mut Self,
        proxy: &ZwlrLayerSurfaceV1,
        event: LayerEvent,
        data: &u64,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            LayerEvent::Configure {
                serial,
                width,
                height,
            } => {
                proxy.ack_configure(serial);
                state.on_configure(*data, width as i32, height as i32, qh);
            }
            LayerEvent::Closed => {
                if let Some(surface) = state
                    .surfaces
                    .iter_mut()
                    .find(|surface| surface.id == *data)
                {
                    surface.closed = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for App {
    fn event(
        _state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel: _ } => {}
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {}
            _ => {}
        }
    }

    wayland_client::event_created_child!(App, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, next_toplevel_id()),
    ]);
}

fn next_toplevel_id() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Dispatch<ZwlrForeignToplevelHandleV1, usize> for App {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        data: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::State { state: bytes } => {
                let fullscreen = bytes
                    .chunks_exact(4)
                    .any(|chunk| u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) == 3);
                state.toplevel_fullscreen.insert(*data, fullscreen);
                state.recompute_fullscreen();
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.toplevel_fullscreen.remove(data);
                state.recompute_fullscreen();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_wayland_display_is_reported() {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return;
        }
        let err = match WaylandBackend::connect(Rgb::BLACK) {
            Ok(_) => panic!("connected without WAYLAND_DISPLAY"),
            Err(err) => err,
        };
        let text = err.to_string();
        assert!(text.to_ascii_lowercase().contains("wayland"), "{text}");
    }
}
