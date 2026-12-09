//! Wallpaper surfaces.
//!
//! X11 draws a pixmap on the root window, which is the surface i3 leaves
//! visible. Wayland asks the compositor for a `zwlr_layer_shell_v1` background
//! surface, the protocol Hyprland and other wlroots compositors implement.
//! `headless` writes PPM frames for tests and machines without a display.

mod headless;
mod hypr;
mod wayland;
mod x11;

use std::path::PathBuf;

pub use headless::{read_ppm, write_ppm, HeadlessBackend};
pub use hypr::{hypr_clients_any_fullscreen, hyprland_socket_path, query_hyprland_fullscreen};
pub use wayland::WaylandBackend;
pub use x11::X11Backend;

use asciilarp::{compose_monitors, MonitorRect, Raster, Rgb};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Auto,
    Wayland,
    X11,
    Headless,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    AsciiLarp(#[from] asciilarp::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Backend(String),
}

pub struct ConnectOptions {
    pub kind: BackendKind,
    pub headless_dir: Option<PathBuf>,
    pub background: Rgb,
}

pub trait Wallpaper {
    fn name(&self) -> &'static str;
    fn monitor_count(&self) -> usize;
    fn present(&mut self, raster: &Raster) -> Result<(), Error>;
    fn fullscreen(&mut self) -> Result<bool, Error>;
    fn poll_fd(&self) -> Option<std::os::fd::RawFd>;
    fn dispatch(&mut self) -> Result<(), Error>;
    fn hide(&mut self) -> Result<(), Error>;
    /// Full virtual screen, or the first output. `None` when the backend has no fixed canvas.
    fn canvas_size(&self) -> Option<(u32, u32)>;
}

pub fn connect(options: ConnectOptions) -> Result<Box<dyn Wallpaper>, Error> {
    match options.kind {
        BackendKind::Headless => {
            let dir = options
                .headless_dir
                .ok_or_else(|| Error::Backend("headless backend needs a directory".into()))?;
            Ok(Box::new(HeadlessBackend::create(dir, options.background)?))
        }
        BackendKind::X11 => Ok(Box::new(X11Backend::connect(None, options.background)?)),
        BackendKind::Wayland => Ok(Box::new(WaylandBackend::connect(options.background)?)),
        BackendKind::Auto => {
            if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
                Ok(Box::new(WaylandBackend::connect(options.background)?))
            } else if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
                Ok(Box::new(X11Backend::connect(None, options.background)?))
            } else {
                Err(Error::Backend(
                    "no WAYLAND_DISPLAY or DISPLAY; use backend = \"headless\" to draw frames to files"
                        .into(),
                ))
            }
        }
    }
}

pub fn monitors_or_full(width: u32, height: u32, monitors: &[MonitorRect]) -> Vec<MonitorRect> {
    if monitors.is_empty() {
        vec![MonitorRect {
            x: 0,
            y: 0,
            width,
            height,
        }]
    } else {
        monitors.to_vec()
    }
}

pub fn frame_for_outputs(
    bounds_w: u32,
    bounds_h: u32,
    monitors: &[MonitorRect],
    raster: &Raster,
    background: Rgb,
) -> Result<Raster, Error> {
    Ok(compose_monitors(
        bounds_w, bounds_h, monitors, raster, background,
    )?)
}
