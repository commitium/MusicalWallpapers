//! asciiLarp reconstructs an image as a grid of solid full-block cells.
//!
//! Each cell is one color, stored and emitted as 24-bit RGB. The glyph used in
//! text output is U+2588 FULL BLOCK (`█`). Wallpaper backends draw that glyph
//! as a solid rectangle, which is what the character is.
//!
//! Frames are sampled with a deterministic box filter. A cell keeps its previous
//! color when the new average is within `temporal_threshold`, so compression
//! noise does not flicker the grid. There is no brightness-ramp alphabet and
//! no dithering: dithering would change cells that did not really change.
//!
//! Animation that consumes these frames is fixed at [`FPS`] (24). The clock
//! lives with playback; this crate only owns the picture.

use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

pub const FPS: u32 = 24;
/// Media timestamp of frame `index` in microseconds. 24 frames land on 1 second.
pub fn frame_pts_us(index: u64) -> u64 {
    index.saturating_mul(1_000_000) / u64::from(FPS)
}
pub const FRAME_PERIOD_US: u64 = 1_000_000 / 24;
/// U+2588 FULL BLOCK. asciiLarp uses this character and no other glyph.
pub const FULL_BLOCK: char = '\u{2588}';

const MAX_COLUMNS: u32 = 480;
const MAX_BLOCK: u32 = 128;
const MAX_RASTER_EDGE: u64 = 8192;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("columns, block width, and block height must be at least 1")]
    InvalidSettings,
    #[error("columns must be at most {MAX_COLUMNS}")]
    ColumnsTooLarge,
    #[error("block width and height must be at most {MAX_BLOCK}")]
    BlockTooLarge,
    #[error("raster edge would exceed {MAX_RASTER_EDGE} pixels")]
    RasterTooLarge,
    #[error("background color must be #RGB or #RRGGBB, got {0}")]
    BadColor(String),
    #[error("frame is empty")]
    EmptyFrame,
    #[error("frame byte length {got} does not match {width}x{height} RGB")]
    BadFrameLength { got: usize, width: u32, height: u32 },
    #[error("no frame has been rendered yet")]
    NoFrame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const BLACK: Self = Self::new(0, 0, 0);
}

/// Parse `#RGB` or `#RRGGBB`. A leading `#` is required.
pub fn parse_hex_rgb(input: &str) -> Result<Rgb, Error> {
    let hex = input
        .trim()
        .strip_prefix('#')
        .ok_or_else(|| Error::BadColor(input.to_string()))?;
    let (r, g, b) = match hex.len() {
        3 => {
            let mut chars = hex.chars();
            let expand = |c: char| {
                let h = c
                    .to_digit(16)
                    .ok_or_else(|| Error::BadColor(input.to_string()))?;
                Ok::<u8, Error>((h * 16 + h) as u8)
            };
            (
                expand(chars.next().unwrap())?,
                expand(chars.next().unwrap())?,
                expand(chars.next().unwrap())?,
            )
        }
        6 => {
            let channel =
                |s: &str| u8::from_str_radix(s, 16).map_err(|_| Error::BadColor(input.to_string()));
            (
                channel(&hex[0..2])?,
                channel(&hex[2..4])?,
                channel(&hex[4..6])?,
            )
        }
        _ => return Err(Error::BadColor(input.to_string())),
    };
    Ok(Rgb::new(r, g, b))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    pub columns: u32,
    pub block_width: u32,
    pub block_height: u32,
    /// A cell keeps its previous color unless some channel moves by more than this.
    pub temporal_threshold: u8,
    /// Letterbox color, `#RGB` or `#RRGGBB`.
    pub background: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            columns: 120,
            block_width: 8,
            block_height: 8,
            temporal_threshold: 8,
            background: "#000000".to_string(),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), Error> {
        if self.columns == 0 || self.block_width == 0 || self.block_height == 0 {
            return Err(Error::InvalidSettings);
        }
        if self.columns > MAX_COLUMNS {
            return Err(Error::ColumnsTooLarge);
        }
        if self.block_width > MAX_BLOCK || self.block_height > MAX_BLOCK {
            return Err(Error::BlockTooLarge);
        }
        if self.columns as u64 * self.block_width as u64 > MAX_RASTER_EDGE {
            return Err(Error::RasterTooLarge);
        }
        let _ = parse_hex_rgb(&self.background)?;
        Ok(())
    }

    pub fn background_rgb(&self) -> Result<Rgb, Error> {
        parse_hex_rgb(&self.background)
    }
}

/// One asciiLarp frame. `cells` is row-major and its length is `columns * rows`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub columns: u32,
    pub rows: u32,
    pub cells: Vec<Rgb>,
}

impl Grid {
    pub fn get(&self, x: u32, y: u32) -> Option<Rgb> {
        if x >= self.columns || y >= self.rows {
            return None;
        }
        self.cells.get((y * self.columns + x) as usize).copied()
    }
}

/// Tight RGB24 image. `rgb.len()` is `width * height * 3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Raster {
    pub fn pixel(&self, x: u32, y: u32) -> Option<Rgb> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = ((y * self.width + x) * 3) as usize;
        Some(Rgb::new(self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]))
    }
}

/// Borrowed RGB24 frame.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub rgb: &'a [u8],
}

impl<'a> Frame<'a> {
    pub fn new(width: u32, height: u32, rgb: &'a [u8]) -> Result<Self, Error> {
        if width == 0 || height == 0 {
            return Err(Error::EmptyFrame);
        }
        let expect = width as usize * height as usize * 3;
        if rgb.len() != expect {
            return Err(Error::BadFrameLength {
                got: rgb.len(),
                width,
                height,
            });
        }
        Ok(Self { width, height, rgb })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug)]
pub struct AsciiLarp {
    settings: Settings,
    grid: Option<Grid>,
}

impl AsciiLarp {
    pub fn new(settings: Settings) -> Result<Self, Error> {
        settings.validate()?;
        Ok(Self {
            settings,
            grid: None,
        })
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn set_settings(&mut self, settings: Settings) -> Result<(), Error> {
        settings.validate()?;
        if settings != self.settings {
            self.grid = None;
        }
        self.settings = settings;
        Ok(())
    }

    /// Drop temporal history. Call this when the source changes.
    pub fn reset(&mut self) {
        self.grid = None;
    }

    pub fn push(&mut self, frame: Frame<'_>) -> Result<(), Error> {
        let (columns, rows) = grid_size(frame.width, frame.height, &self.settings)?;
        if rows as u64 * self.settings.block_height as u64 > MAX_RASTER_EDGE {
            return Err(Error::RasterTooLarge);
        }
        let mut cells = Vec::with_capacity((columns * rows) as usize);
        for row in 0..rows {
            let (y0, y1) = cell_bounds(row, rows, frame.height);
            for col in 0..columns {
                let (x0, x1) = cell_bounds(col, columns, frame.width);
                cells.push(average_rect(frame.rgb, frame.width, x0, x1, y0, y1));
            }
        }
        if let Some(prev) = &self.grid {
            if prev.columns == columns && prev.rows == rows {
                let threshold = self.settings.temporal_threshold;
                for (cell, old) in cells.iter_mut().zip(prev.cells.iter()) {
                    if !channel_exceeds(*old, *cell, threshold) {
                        *cell = *old;
                    }
                }
            }
        }
        self.grid = Some(Grid {
            columns,
            rows,
            cells,
        });
        Ok(())
    }

    pub fn grid(&self) -> Option<&Grid> {
        self.grid.as_ref()
    }

    pub fn raster(&self) -> Result<Raster, Error> {
        self.raster_with_gain(1.0)
    }

    /// Scale cell colors for a music-mode pulse. The stored grid is unchanged,
    /// so the pulse is not baked into temporal history.
    pub fn raster_with_gain(&self, gain: f32) -> Result<Raster, Error> {
        let grid = self.grid.as_ref().ok_or(Error::NoFrame)?;
        Ok(rasterize(
            grid,
            self.settings.block_width,
            self.settings.block_height,
            gain,
        ))
    }

    pub fn ansi(&self) -> Result<String, Error> {
        self.ansi_with_gain(1.0)
    }

    pub fn ansi_with_gain(&self, gain: f32) -> Result<String, Error> {
        let grid = self.grid.as_ref().ok_or(Error::NoFrame)?;
        Ok(grid_to_ansi(grid, gain))
    }
}

/// Rows that keep `src_w / src_h` given square-or-rectangular cells.
///
/// `(columns * block_width) / (rows * block_height) == src_w / src_h`,
/// so `rows = columns * block_width * src_h / (block_height * src_w)`,
/// rounded to the nearest integer and at least 1.
pub fn grid_size(src_w: u32, src_h: u32, settings: &Settings) -> Result<(u32, u32), Error> {
    settings.validate()?;
    if src_w == 0 || src_h == 0 {
        return Err(Error::EmptyFrame);
    }
    let numer = settings.columns as u64 * settings.block_width as u64 * src_h as u64;
    let denom = settings.block_height as u64 * src_w as u64;
    let rows = div_round(numer, denom);
    Ok((settings.columns, rows))
}

/// Size ffmpeg should emit before the box filter. About four source samples
/// per cell, capped so a large file is not decoded at full resolution, and
/// never larger than the source.
pub fn decode_dimensions(src_w: u32, src_h: u32, settings: &Settings) -> Result<(u32, u32), Error> {
    let (cols, rows) = grid_size(src_w, src_h, settings)?;
    let mut w = (cols.saturating_mul(4)).clamp(2, 960);
    let mut h = (rows.saturating_mul(4)).clamp(2, 960);
    w = even_down(w);
    h = even_down(h);
    if src_w <= w || src_h <= h {
        return Ok((even_down(src_w.max(2)), even_down(src_h.max(2))));
    }
    Ok((w, h))
}

pub fn grid_to_ansi(grid: &Grid, gain: f32) -> String {
    let mut out = String::with_capacity(grid.cells.len() * 24);
    for row in 0..grid.rows {
        for col in 0..grid.columns {
            let color = apply_gain(grid.get(col, row).unwrap_or(Rgb::BLACK), gain);
            let _ = write!(
                out,
                "\u{1b}[38;2;{};{};{}m{FULL_BLOCK}",
                color.r, color.g, color.b
            );
        }
        out.push_str("\u{1b}[0m\n");
    }
    out
}

/// Brightness used by optional music-mode reaction. `rms` is a 0..1 level.
/// The curve is a square root so quiet passages still move the picture,
/// mapped into 0.82..=1.0 so the artwork stays visible at silence.
pub fn reactive_gain(rms: f32) -> f32 {
    let shaped = rms.clamp(0.0, 1.0).sqrt();
    0.82 + 0.18 * shaped
}

pub fn gain_changed(previous: f32, next: f32) -> bool {
    (previous - next).abs() >= 0.02
}

/// Crop the center of `src` to the aspect ratio of `dst_w` x `dst_h`.
/// The idle wallpaper uses this before scaling so `fill` covers the screen.
pub fn cover_crop(src: &Raster, dst_w: u32, dst_h: u32) -> Result<Raster, Error> {
    check_raster(src)?;
    if dst_w == 0 || dst_h == 0 {
        return Err(Error::EmptyFrame);
    }
    let src_aspect = src.width as f64 / src.height as f64;
    let dst_aspect = dst_w as f64 / dst_h as f64;
    let (crop_w, crop_h) = if src_aspect > dst_aspect {
        let crop_w = ((src.height as f64) * dst_aspect).round() as u32;
        (crop_w.clamp(1, src.width), src.height)
    } else {
        let crop_h = ((src.width as f64) / dst_aspect).round() as u32;
        (src.width, crop_h.clamp(1, src.height))
    };
    let x0 = (src.width - crop_w) / 2;
    let y0 = (src.height - crop_h) / 2;
    let mut rgb = Vec::with_capacity((crop_w * crop_h * 3) as usize);
    for y in y0..y0 + crop_h {
        let start = ((y * src.width + x0) * 3) as usize;
        let end = start + (crop_w * 3) as usize;
        rgb.extend_from_slice(&src.rgb[start..end]);
    }
    Ok(Raster {
        width: crop_w,
        height: crop_h,
        rgb,
    })
}

pub fn place_on_canvas(src: &Raster, dst_w: u32, dst_h: u32, bg: Rgb) -> Result<Raster, Error> {
    check_raster(src)?;
    if dst_w == 0 || dst_h == 0 {
        return Err(Error::EmptyFrame);
    }
    let mut dst = Raster {
        width: dst_w,
        height: dst_h,
        rgb: vec![0u8; dst_w as usize * dst_h as usize * 3],
    };
    fill_rgb(&mut dst, bg);
    let (fit_w, fit_h) = fit_inside(src.width, src.height, dst_w, dst_h);
    let integer = (dst_w / src.width).min(dst_h / src.height);
    // An integer scale keeps every block the same size. Use it when it still
    // covers the screen. A 1080p monitor is not an integer multiple of a
    // 960px grid, and stopping at 1x leaves the picture in a small rectangle.
    let integer_w = u64::from(src.width).saturating_mul(u64::from(integer));
    let integer_h = u64::from(src.height).saturating_mul(u64::from(integer));
    let use_integer = integer >= 1
        && integer_w <= u64::from(u32::MAX)
        && integer_h <= u64::from(u32::MAX)
        && integer_w * 100 >= u64::from(fit_w) * 92
        && integer_h * 100 >= u64::from(fit_h) * 92;
    let (draw_w, draw_h, scale) = if use_integer {
        (integer_w as u32, integer_h as u32, Some(integer))
    } else {
        (fit_w, fit_h, None)
    };
    let off_x = (dst_w - draw_w) / 2;
    let off_y = (dst_h - draw_h) / 2;
    for y in 0..draw_h {
        for x in 0..draw_w {
            let (sx, sy) = if let Some(scale) = scale {
                (x / scale, y / scale)
            } else {
                (
                    ((x as u64 * src.width as u64) / draw_w as u64).min(src.width as u64 - 1)
                        as u32,
                    ((y as u64 * src.height as u64) / draw_h as u64).min(src.height as u64 - 1)
                        as u32,
                )
            };
            let color = src.pixel(sx, sy).unwrap_or(bg);
            put(&mut dst, off_x + x, off_y + y, color);
        }
    }
    Ok(dst)
}

/// Columns that fill `canvas_w` at the configured block size, and never fewer
/// than the user's setting. A 1920-wide screen with 8px blocks uses 240
/// columns so the grid is the width of the monitor instead of a 960px inset.
pub fn display_columns(canvas_w: u32, block_w: u32, configured: u32) -> u32 {
    let block = block_w.max(1);
    let fitted = (canvas_w / block).clamp(16, MAX_COLUMNS);
    let mut columns = fitted.max(configured.max(16)).min(MAX_COLUMNS);
    while columns > 16 && columns as u64 * u64::from(block) > MAX_RASTER_EDGE {
        columns -= 1;
    }
    columns
}

/// Draw `src` once per monitor, letterboxed, into a virtual framebuffer.
pub fn compose_monitors(
    bounds_w: u32,
    bounds_h: u32,
    monitors: &[MonitorRect],
    src: &Raster,
    bg: Rgb,
) -> Result<Raster, Error> {
    if bounds_w == 0 || bounds_h == 0 {
        return Err(Error::EmptyFrame);
    }
    let mut canvas = Raster {
        width: bounds_w,
        height: bounds_h,
        rgb: vec![0u8; bounds_w as usize * bounds_h as usize * 3],
    };
    fill_rgb(&mut canvas, bg);
    let monitors = if monitors.is_empty() {
        vec![MonitorRect {
            x: 0,
            y: 0,
            width: bounds_w,
            height: bounds_h,
        }]
    } else {
        monitors.to_vec()
    };
    for monitor in monitors {
        if monitor.width == 0 || monitor.height == 0 {
            continue;
        }
        let placed = place_on_canvas(src, monitor.width, monitor.height, bg)?;
        blit(&mut canvas, monitor.x, monitor.y, &placed);
    }
    Ok(canvas)
}

fn rasterize(grid: &Grid, block_w: u32, block_h: u32, gain: f32) -> Raster {
    let width = grid.columns * block_w;
    let height = grid.rows * block_h;
    let mut rgb = vec![0u8; (width * height * 3) as usize];
    for row in 0..grid.rows {
        for col in 0..grid.columns {
            let color = apply_gain(grid.get(col, row).unwrap_or(Rgb::BLACK), gain);
            for by in 0..block_h {
                let y = row * block_h + by;
                for bx in 0..block_w {
                    let x = col * block_w + bx;
                    let i = ((y * width + x) * 3) as usize;
                    rgb[i] = color.r;
                    rgb[i + 1] = color.g;
                    rgb[i + 2] = color.b;
                }
            }
        }
    }
    Raster { width, height, rgb }
}

fn channel_exceeds(previous: Rgb, next: Rgb, threshold: u8) -> bool {
    previous.r.abs_diff(next.r) > threshold
        || previous.g.abs_diff(next.g) > threshold
        || previous.b.abs_diff(next.b) > threshold
}

pub fn apply_gain(color: Rgb, gain: f32) -> Rgb {
    if !gain.is_finite() || (gain - 1.0).abs() < f32::EPSILON {
        return color;
    }
    let scale = |channel: u8| -> u8 {
        let value = (channel as f32 * gain).round();
        if value <= 0.0 {
            0
        } else if value >= 255.0 {
            255
        } else {
            value as u8
        }
    };
    Rgb::new(scale(color.r), scale(color.g), scale(color.b))
}

fn div_round(numer: u64, denom: u64) -> u32 {
    debug_assert!(denom > 0);
    ((numer + denom / 2) / denom).max(1) as u32
}

fn even_down(value: u32) -> u32 {
    let value = value.max(2);
    if value % 2 == 1 {
        value - 1
    } else {
        value
    }
}

fn cell_bounds(cell: u32, cells: u32, src: u32) -> (u32, u32) {
    let start = (cell as u64 * src as u64 / cells as u64) as u32;
    let end = ((cell as u64 + 1) * src as u64 / cells as u64) as u32;
    if end <= start {
        let x = start.min(src - 1);
        (x, x + 1)
    } else {
        (start, end.min(src))
    }
}

fn average_rect(rgb: &[u8], src_w: u32, x0: u32, x1: u32, y0: u32, y1: u32) -> Rgb {
    let mut r = 0u64;
    let mut g = 0u64;
    let mut b = 0u64;
    let mut n = 0u64;
    for y in y0..y1 {
        let row = (y * src_w) as usize * 3;
        for x in x0..x1 {
            let i = row + x as usize * 3;
            r += rgb[i] as u64;
            g += rgb[i + 1] as u64;
            b += rgb[i + 2] as u64;
            n += 1;
        }
    }
    if n == 0 {
        return Rgb::BLACK;
    }
    let half = n / 2;
    Rgb::new(
        ((r + half) / n) as u8,
        ((g + half) / n) as u8,
        ((b + half) / n) as u8,
    )
}

fn fit_inside(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> (u32, u32) {
    let by_w_h = (dst_w as u64 * src_h as u64) / src_w as u64;
    if by_w_h <= dst_h as u64 && by_w_h >= 1 {
        (dst_w, by_w_h as u32)
    } else {
        let by_h_w = (dst_h as u64 * src_w as u64) / src_h as u64;
        (by_h_w.max(1) as u32, dst_h.max(1))
    }
}

fn fill_rgb(raster: &mut Raster, color: Rgb) {
    for px in raster.rgb.chunks_exact_mut(3) {
        px[0] = color.r;
        px[1] = color.g;
        px[2] = color.b;
    }
}

fn put(raster: &mut Raster, x: u32, y: u32, color: Rgb) {
    let i = ((y * raster.width + x) * 3) as usize;
    raster.rgb[i] = color.r;
    raster.rgb[i + 1] = color.g;
    raster.rgb[i + 2] = color.b;
}

fn blit(dst: &mut Raster, x: i32, y: i32, src: &Raster) {
    for row in 0..src.height {
        let dy = y + row as i32;
        if dy < 0 || dy >= dst.height as i32 {
            continue;
        }
        for col in 0..src.width {
            let dx = x + col as i32;
            if dx < 0 || dx >= dst.width as i32 {
                continue;
            }
            let color = src.pixel(col, row).unwrap_or(Rgb::BLACK);
            put(dst, dx as u32, dy as u32, color);
        }
    }
}

fn check_raster(src: &Raster) -> Result<(), Error> {
    if src.width == 0 || src.height == 0 {
        return Err(Error::EmptyFrame);
    }
    let expect = src.width as usize * src.height as usize * 3;
    if src.rgb.len() != expect {
        return Err(Error::BadFrameLength {
            got: src.rgb.len(),
            width: src.width,
            height: src.height,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, color: Rgb) -> Vec<u8> {
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..width * height {
            rgb.extend_from_slice(&[color.r, color.g, color.b]);
        }
        rgb
    }

    fn settings(columns: u32, bw: u32, bh: u32, threshold: u8) -> Settings {
        Settings {
            columns,
            block_width: bw,
            block_height: bh,
            temporal_threshold: threshold,
            background: "#000000".into(),
        }
    }

    #[test]
    fn aspect_ratio_is_preserved_for_square_blocks() {
        let settings = settings(32, 8, 8, 0);
        let (cols, rows) = grid_size(320, 180, &settings).unwrap();
        assert_eq!((cols, rows), (32, 18));
        let raster_w = cols * 8;
        let raster_h = rows * 8;
        let src_aspect = 320.0 / 180.0;
        let out_aspect = raster_w as f64 / raster_h as f64;
        assert!((src_aspect - out_aspect).abs() < 0.001);
    }

    #[test]
    fn rectangular_blocks_still_match_source_aspect() {
        let settings = settings(32, 8, 16, 0);
        let (cols, rows) = grid_size(320, 180, &settings).unwrap();
        assert_eq!((cols, rows), (32, 9));
        let out_aspect = (cols * 8) as f64 / (rows * 16) as f64;
        assert!((out_aspect - (320.0 / 180.0)).abs() < 0.001);
    }

    #[test]
    fn half_up_rounding_on_awkward_aspect() {
        let settings = settings(10, 8, 16, 0);
        let (cols, rows) = grid_size(100, 50, &settings).unwrap();
        assert_eq!((cols, rows), (10, 3));
    }

    #[test]
    fn solid_color_fills_every_cell_and_ansi_uses_only_full_blocks() {
        let mut renderer = AsciiLarp::new(settings(4, 2, 2, 0)).unwrap();
        let rgb = solid(8, 8, Rgb::new(10, 20, 30));
        renderer.push(Frame::new(8, 8, &rgb).unwrap()).unwrap();
        let grid = renderer.grid().unwrap();
        assert!(grid.cells.iter().all(|c| *c == Rgb::new(10, 20, 30)));
        let raster = renderer.raster().unwrap();
        assert_eq!(raster.width, 8);
        assert_eq!(raster.height, grid.rows * 2);
        assert!(raster.rgb.chunks(3).all(|p| p == [10, 20, 30]));
        let ansi = renderer.ansi().unwrap();
        assert!(ansi.contains("\u{1b}[38;2;10;20;30m█"));
        let stripped: String = ansi
            .chars()
            .filter(|c| {
                !c.is_control()
                    && *c != '\u{1b}'
                    && !c.is_ascii_digit()
                    && *c != '['
                    && *c != ';'
                    && *c != 'm'
            })
            .collect();
        assert!(stripped.chars().all(|c| c == FULL_BLOCK || c == '\n'));
        assert!(!ansi.contains('@'));
        assert!(!ansi.contains('#'));
    }

    #[test]
    fn left_right_split_follows_cell_bounds() {
        let width = 4u32;
        let height = 2u32;
        let mut rgb = Vec::new();
        for _y in 0..height {
            for x in 0..width {
                if x < 2 {
                    rgb.extend_from_slice(&[255, 0, 0]);
                } else {
                    rgb.extend_from_slice(&[0, 0, 255]);
                }
            }
        }
        let mut renderer = AsciiLarp::new(settings(2, 1, 1, 0)).unwrap();
        renderer
            .push(Frame::new(width, height, &rgb).unwrap())
            .unwrap();
        let grid = renderer.grid().unwrap();
        assert_eq!(grid.rows, 1);
        assert_eq!(grid.get(0, 0), Some(Rgb::new(255, 0, 0)));
        assert_eq!(grid.get(1, 0), Some(Rgb::new(0, 0, 255)));
    }

    #[test]
    fn temporal_hysteresis_holds_then_updates_and_reset_forgets() {
        let mut renderer = AsciiLarp::new(settings(1, 1, 1, 8)).unwrap();
        let red = solid(2, 2, Rgb::new(100, 40, 40));
        renderer.push(Frame::new(2, 2, &red).unwrap()).unwrap();
        let near = solid(2, 2, Rgb::new(103, 42, 41));
        renderer.push(Frame::new(2, 2, &near).unwrap()).unwrap();
        assert_eq!(
            renderer.grid().unwrap().get(0, 0),
            Some(Rgb::new(100, 40, 40))
        );
        let far = solid(2, 2, Rgb::new(140, 40, 40));
        renderer.push(Frame::new(2, 2, &far).unwrap()).unwrap();
        assert_eq!(
            renderer.grid().unwrap().get(0, 0),
            Some(Rgb::new(140, 40, 40))
        );
        renderer.reset();
        renderer.push(Frame::new(2, 2, &near).unwrap()).unwrap();
        assert_eq!(
            renderer.grid().unwrap().get(0, 0),
            Some(Rgb::new(103, 42, 41))
        );
    }

    #[test]
    fn gain_does_not_stick_in_the_grid() {
        let mut renderer = AsciiLarp::new(settings(1, 1, 1, 0)).unwrap();
        let rgb = solid(2, 2, Rgb::new(100, 100, 100));
        renderer.push(Frame::new(2, 2, &rgb).unwrap()).unwrap();
        let pulsed = renderer.raster_with_gain(0.5).unwrap();
        assert_eq!(pulsed.pixel(0, 0), Some(Rgb::new(50, 50, 50)));
        assert_eq!(
            renderer.grid().unwrap().get(0, 0),
            Some(Rgb::new(100, 100, 100))
        );
        let plain = renderer.raster().unwrap();
        assert_eq!(plain.pixel(0, 0), Some(Rgb::new(100, 100, 100)));
    }

    #[test]
    fn reactive_gain_endpoints() {
        assert!((reactive_gain(0.0) - 0.82).abs() < 1e-5);
        assert!((reactive_gain(1.0) - 1.0).abs() < 1e-5);
        assert!((reactive_gain(0.25) - (0.82 + 0.18 * 0.5)).abs() < 1e-5);
        assert!(!gain_changed(0.90, 0.91));
        assert!(gain_changed(0.80, 0.90));
    }

    #[test]
    fn small_grid_is_scaled_up_to_fill_the_monitor() {
        let src = Raster {
            width: 100,
            height: 50,
            rgb: solid(100, 50, Rgb::new(200, 10, 10)),
        };
        let placed = place_on_canvas(&src, 190, 100, Rgb::BLACK).unwrap();
        assert_eq!(placed.pixel(8, 50), Some(Rgb::new(200, 10, 10)));
        assert_eq!(placed.pixel(180, 50), Some(Rgb::new(200, 10, 10)));
        assert!(placed.width == 190 && placed.height == 100);
    }

    #[test]
    fn display_columns_track_the_monitor() {
        assert_eq!(display_columns(1920, 8, 120), 240);
        assert_eq!(display_columns(2560, 8, 120), 320);
        assert_eq!(display_columns(3840, 8, 120), 480);
        assert_eq!(display_columns(800, 8, 120), 120);
    }

    #[test]
    fn letterbox_integer_scale_centers_and_bars_use_background() {
        let src = Raster {
            width: 2,
            height: 2,
            rgb: solid(2, 2, Rgb::new(255, 0, 0)),
        };
        let placed = place_on_canvas(&src, 8, 6, Rgb::new(0, 0, 1)).unwrap();
        assert_eq!(placed.pixel(0, 0), Some(Rgb::new(0, 0, 1)));
        assert_eq!(placed.pixel(1, 0), Some(Rgb::new(255, 0, 0)));
        assert_eq!(placed.pixel(6, 5), Some(Rgb::new(255, 0, 0)));
        assert_eq!(placed.pixel(7, 0), Some(Rgb::new(0, 0, 1)));
    }

    #[test]
    fn two_monitors_each_receive_the_frame() {
        let src = Raster {
            width: 2,
            height: 2,
            rgb: solid(2, 2, Rgb::new(0, 255, 0)),
        };
        let monitors = [
            MonitorRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            },
            MonitorRect {
                x: 6,
                y: 0,
                width: 4,
                height: 4,
            },
        ];
        let canvas = compose_monitors(10, 4, &monitors, &src, Rgb::BLACK).unwrap();
        assert_eq!(canvas.pixel(1, 1), Some(Rgb::new(0, 255, 0)));
        assert_eq!(canvas.pixel(8, 1), Some(Rgb::new(0, 255, 0)));
        assert_eq!(canvas.pixel(5, 1), Some(Rgb::BLACK));
    }

    #[test]
    fn cover_crop_keeps_the_center_square() {
        let mut rgb = Vec::new();
        for _y in 0..2 {
            rgb.extend_from_slice(&[1, 0, 0, 9, 9, 9, 9, 9, 9, 2, 0, 0]);
        }
        let src = Raster {
            width: 4,
            height: 2,
            rgb,
        };
        let cropped = cover_crop(&src, 100, 100).unwrap();
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(cropped.pixel(0, 0), Some(Rgb::new(9, 9, 9)));
    }

    #[test]
    fn rejects_bad_frames_and_colors() {
        assert!(Frame::new(1, 1, &[0, 0]).is_err());
        assert!(parse_hex_rgb("#ff00aa").is_ok());
        assert_eq!(parse_hex_rgb("#abc").unwrap(), Rgb::new(0xaa, 0xbb, 0xcc));
        assert!(parse_hex_rgb("ff00aa").is_err());
        assert!(Settings {
            columns: 0,
            ..Settings::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn same_input_is_stable_across_pushes() {
        let mut renderer = AsciiLarp::new(settings(5, 3, 3, 4)).unwrap();
        let mut rgb = Vec::new();
        for y in 0..30u32 {
            for x in 0..40u32 {
                rgb.extend_from_slice(&[(x * 3) as u8, (y * 5) as u8, 128]);
            }
        }
        renderer.push(Frame::new(40, 30, &rgb).unwrap()).unwrap();
        let first = renderer.grid().unwrap().cells.clone();
        renderer.push(Frame::new(40, 30, &rgb).unwrap()).unwrap();
        assert_eq!(renderer.grid().unwrap().cells, first);
    }
}
