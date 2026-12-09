//! Root-window wallpaper for X11.
//!
//! i3 does not cover the root window, so a pixmap copied onto it is the
//! wallpaper. The same path works under a plain X server. Fullscreen pause
//! reads `_NET_WM_STATE_FULLSCREEN`, which i3 sets.

use asciilarp::{MonitorRect, Raster, Rgb};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateGCAux, Gcontext, ImageFormat,
    ImageOrder, Pixmap, PropMode, Window,
};
use x11rb::rust_connection::RustConnection;

use super::{Error, Wallpaper};

pub struct X11Backend {
    conn: RustConnection,
    root: Window,
    depth: u8,
    width: u16,
    height: u16,
    pixmap: Pixmap,
    gc: Gcontext,
    monitors: Vec<MonitorRect>,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
    lsb_first: bool,
    bytes_per_pixel: usize,
    atom_state: u32,
    atom_fullscreen: u32,
    atom_client_list: u32,
    background: Rgb,
    canvas: Vec<u8>,
    ximage: Vec<u8>,
    hidden: bool,
}

impl X11Backend {
    pub fn connect(display: Option<&str>, background: Rgb) -> Result<Self, Error> {
        let (conn, screen_num) = RustConnection::connect(display)
            .map_err(|err| Error::Backend(format!("X11 connect failed: {err}")))?;
        let setup = conn.setup();
        let screen = &setup.roots[screen_num];
        let root = screen.root;
        let depth = screen.root_depth;
        let width = screen.width_in_pixels;
        let height = screen.height_in_pixels;
        let (red_mask, green_mask, blue_mask) = visual_masks(screen, screen.root_visual)
            .ok_or_else(|| Error::Backend("X11 visual masks were not found".into()))?;
        let bytes_per_pixel = setup
            .pixmap_formats
            .iter()
            .find(|format| format.depth == depth)
            .map(|format| (format.bits_per_pixel / 8) as usize)
            .unwrap_or(4);
        if bytes_per_pixel != 4 {
            return Err(Error::Backend(format!(
                "X11 depth {depth} uses {bytes_per_pixel} bytes per pixel; MusicalWallpapers needs 32-bit pixels"
            )));
        }
        let pixmap = conn.generate_id().map_err(xerr)?;
        conn.create_pixmap(depth, pixmap, root, width, height)
            .map_err(xerr)?
            .check()
            .map_err(xerr)?;
        let gc = conn.generate_id().map_err(xerr)?;
        conn.create_gc(gc, pixmap, &CreateGCAux::new().graphics_exposures(0))
            .map_err(xerr)?
            .check()
            .map_err(xerr)?;
        let lsb_first = setup.image_byte_order == ImageOrder::LSB_FIRST;
        let atom_state = intern(&conn, b"_NET_WM_STATE")?;
        let atom_fullscreen = intern(&conn, b"_NET_WM_STATE_FULLSCREEN")?;
        let atom_client_list = intern(&conn, b"_NET_CLIENT_LIST")?;
        let root_pixmap = intern(&conn, b"_XROOTPMAP_ID")?;
        let esetroot = intern(&conn, b"ESETROOT_PMAP_ID")?;
        remember_pixmap(&conn, root, root_pixmap, pixmap)?;
        remember_pixmap(&conn, root, esetroot, pixmap)?;
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().background_pixmap(pixmap),
        )
        .map_err(xerr)?
        .check()
        .map_err(xerr)?;
        let monitors = read_monitors(&conn, root, width, height);
        Ok(Self {
            conn,
            root,
            depth,
            width,
            height,
            pixmap,
            gc,
            monitors,
            red_mask,
            green_mask,
            blue_mask,
            lsb_first,
            bytes_per_pixel,
            atom_state,
            atom_fullscreen,
            atom_client_list,
            background,
            canvas: Vec::new(),
            ximage: Vec::new(),
            hidden: false,
        })
    }

    pub fn screen_size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    fn upload(&mut self, rgb: &[u8], width: u32, height: u32) -> Result<(), Error> {
        let stride = width as usize * self.bytes_per_pixel;
        let needed = stride * height as usize;
        if self.ximage.len() != needed {
            self.ximage.resize(needed, 0);
        }
        for y in 0..height {
            for x in 0..width {
                let s = ((y * width + x) * 3) as usize;
                let pixel = pack_pixel(
                    rgb[s],
                    rgb[s + 1],
                    rgb[s + 2],
                    self.red_mask,
                    self.green_mask,
                    self.blue_mask,
                );
                let bytes = if self.lsb_first {
                    pixel.to_le_bytes()
                } else {
                    pixel.to_be_bytes()
                };
                let d = y as usize * stride + x as usize * self.bytes_per_pixel;
                self.ximage[d..d + 4].copy_from_slice(&bytes);
            }
        }
        let max_request = self.conn.maximum_request_bytes();
        let rows_per =
            ((max_request.saturating_sub(256)) / stride.max(1)).clamp(1, height as usize);
        let mut row = 0usize;
        while row < height as usize {
            let rows = rows_per.min(height as usize - row);
            let start = row * stride;
            let end = start + rows * stride;
            self.conn
                .put_image(
                    ImageFormat::Z_PIXMAP,
                    self.pixmap,
                    self.gc,
                    width as u16,
                    rows as u16,
                    0,
                    row as i16,
                    0,
                    self.depth,
                    &self.ximage[start..end],
                )
                .map_err(xerr)?;
            row += rows;
        }
        self.conn
            .copy_area(
                self.pixmap,
                self.root,
                self.gc,
                0,
                0,
                0,
                0,
                self.width,
                self.height,
            )
            .map_err(xerr)?;
        self.conn.flush().map_err(xerr)?;
        Ok(())
    }
}

impl Wallpaper for X11Backend {
    fn name(&self) -> &'static str {
        "x11"
    }

    fn monitor_count(&self) -> usize {
        self.monitors.len().max(1)
    }

    fn present(&mut self, raster: &Raster) -> Result<(), Error> {
        if self.hidden {
            return Ok(());
        }
        let composed = super::frame_for_outputs(
            self.width as u32,
            self.height as u32,
            &self.monitors,
            raster,
            self.background,
        )?;
        self.canvas.clear();
        self.canvas.extend_from_slice(&composed.rgb);
        let width = composed.width;
        let height = composed.height;
        self.upload(&self.canvas.clone(), width, height)
    }

    fn fullscreen(&mut self) -> Result<bool, Error> {
        let reply = self
            .conn
            .get_property(
                false,
                self.root,
                self.atom_client_list,
                AtomEnum::WINDOW,
                0,
                1024,
            )
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?;
        let Some(clients) = reply.value32() else {
            return Ok(false);
        };
        let clients: Vec<u32> = clients.collect();
        for window in clients {
            let state = self
                .conn
                .get_property(false, window, self.atom_state, AtomEnum::ATOM, 0, 64)
                .map_err(xerr)?
                .reply();
            let Ok(state) = state else {
                continue;
            };
            if state
                .value32()
                .into_iter()
                .flatten()
                .any(|atom| atom == self.atom_fullscreen)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn poll_fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::unix::io::AsRawFd;
        Some(self.conn.stream().as_raw_fd())
    }

    fn dispatch(&mut self) -> Result<(), Error> {
        while self.conn.poll_for_event().map_err(xerr)?.is_some() {}
        Ok(())
    }

    fn hide(&mut self) -> Result<(), Error> {
        self.hidden = true;
        Ok(())
    }

    fn canvas_size(&self) -> Option<(u32, u32)> {
        Some(self.screen_size())
    }
}

impl X11Backend {
    pub fn sample_root(&self, x: i16, y: i16) -> Result<Rgb, Error> {
        let reply = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, self.root, x, y, 1, 1, u32::MAX)
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?;
        if reply.data.len() < 4 {
            return Err(Error::Backend("X11 GetImage returned a short pixel".into()));
        }
        let pixel = if self.lsb_first {
            u32::from_le_bytes([reply.data[0], reply.data[1], reply.data[2], reply.data[3]])
        } else {
            u32::from_be_bytes([reply.data[0], reply.data[1], reply.data[2], reply.data[3]])
        };
        Ok(Rgb::new(
            unpack_channel(pixel, self.red_mask),
            unpack_channel(pixel, self.green_mask),
            unpack_channel(pixel, self.blue_mask),
        ))
    }
}

fn intern(conn: &RustConnection, name: &[u8]) -> Result<u32, Error> {
    Ok(conn
        .intern_atom(false, name)
        .map_err(xerr)?
        .reply()
        .map_err(xerr)?
        .atom)
}

fn remember_pixmap(
    conn: &RustConnection,
    root: Window,
    atom: u32,
    pixmap: Pixmap,
) -> Result<(), Error> {
    conn.change_property(
        PropMode::REPLACE,
        root,
        atom,
        AtomEnum::PIXMAP,
        32,
        1,
        &pixmap.to_ne_bytes(),
    )
    .map_err(xerr)?
    .check()
    .map_err(xerr)?;
    Ok(())
}

fn read_monitors(conn: &RustConnection, root: Window, width: u16, height: u16) -> Vec<MonitorRect> {
    let resources = match conn.randr_get_screen_resources_current(root) {
        Ok(cookie) => cookie.reply(),
        Err(_) => return full_screen(width, height),
    };
    let resources = match resources {
        Ok(resources) => resources,
        Err(_) => return full_screen(width, height),
    };
    let mut monitors = Vec::new();
    for output in resources.outputs {
        let info = match conn.randr_get_output_info(output, resources.config_timestamp) {
            Ok(cookie) => cookie.reply(),
            Err(_) => continue,
        };
        let Ok(info) = info else { continue };
        if info.connection != randr::Connection::CONNECTED || info.crtc == 0 {
            continue;
        }
        let crtc = match conn.randr_get_crtc_info(info.crtc, resources.config_timestamp) {
            Ok(cookie) => cookie.reply(),
            Err(_) => continue,
        };
        let Ok(crtc) = crtc else { continue };
        if crtc.width == 0 || crtc.height == 0 {
            continue;
        }
        monitors.push(MonitorRect {
            x: i32::from(crtc.x),
            y: i32::from(crtc.y),
            width: u32::from(crtc.width),
            height: u32::from(crtc.height),
        });
    }
    if monitors.is_empty() {
        full_screen(width, height)
    } else {
        monitors
    }
}

fn full_screen(width: u16, height: u16) -> Vec<MonitorRect> {
    vec![MonitorRect {
        x: 0,
        y: 0,
        width: u32::from(width),
        height: u32::from(height),
    }]
}

fn visual_masks(screen: &x11rb::protocol::xproto::Screen, visual: u32) -> Option<(u32, u32, u32)> {
    for depth in &screen.allowed_depths {
        for candidate in &depth.visuals {
            if candidate.visual_id == visual {
                return Some((
                    candidate.red_mask,
                    candidate.green_mask,
                    candidate.blue_mask,
                ));
            }
        }
    }
    None
}

fn pack_pixel(r: u8, g: u8, b: u8, red: u32, green: u32, blue: u32) -> u32 {
    pack_channel(r, red) | pack_channel(g, green) | pack_channel(b, blue)
}

fn pack_channel(value: u8, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let width = (mask >> shift).count_ones();
    let scaled = if width >= 8 {
        u32::from(value) << (width - 8)
    } else {
        u32::from(value) >> (8 - width)
    };
    (scaled & ((1u32 << width) - 1)) << shift
}

fn unpack_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let width = (mask >> shift).count_ones();
    let raw = (pixel & mask) >> shift;
    if width >= 8 {
        (raw >> (width - 8)) as u8
    } else {
        (raw << (8 - width)) as u8
    }
}

fn xerr(err: impl std::fmt::Display) -> Error {
    Error::Backend(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    struct Xvfb(std::process::Child);
    impl Drop for Xvfb {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn root_window_receives_block_colors() {
        let display_num = 300 + (std::process::id() % 200);
        let display = format!(":{display_num}");
        let socket = format!("/tmp/.X11-unix/X{display_num}");
        let _ = std::fs::remove_file(&socket);
        let child = Command::new("Xvfb")
            .args([&display, "-screen", "0", "640x480x24", "-nolisten", "tcp"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("Xvfb");
        let _guard = Xvfb(child);
        let start = Instant::now();
        while !std::path::Path::new(&socket).exists() {
            if start.elapsed() > Duration::from_secs(5) {
                panic!("Xvfb did not create {socket}");
            }
            thread::sleep(Duration::from_millis(20));
        }
        let mut backend = X11Backend::connect(Some(&display), Rgb::new(0, 0, 1)).unwrap();
        let (width, height) = backend.screen_size();
        assert_eq!((width, height), (640, 480));
        let mut rgb = vec![0u8; (width * height * 3) as usize];
        for y in 0..height {
            for x in 0..width {
                let i = ((y * width + x) * 3) as usize;
                if x < width / 2 {
                    rgb[i] = 220;
                    rgb[i + 1] = 10;
                    rgb[i + 2] = 10;
                } else {
                    rgb[i] = 10;
                    rgb[i + 1] = 10;
                    rgb[i + 2] = 220;
                }
            }
        }
        let raster = Raster { width, height, rgb };
        backend.present(&raster).unwrap();
        // Round-trip so GetImage sees the copy.
        let _ = backend.conn.get_input_focus().unwrap().reply();
        let left = backend.sample_root(20, 40).unwrap();
        let right = backend.sample_root(620, 40).unwrap();
        assert!(left.r > 180 && left.g < 40 && left.b < 40, "left {left:?}");
        assert!(
            right.b > 180 && right.r < 40 && right.g < 40,
            "right {right:?}"
        );
        assert!(!backend.fullscreen().unwrap());
    }
}
