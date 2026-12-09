//! Offline asciiLarp export.
//!
//! `mwp render` decodes a local file with ffmpeg and writes PNG frames plus
//! one ANSI text frame. It does not open a display and it does not play audio.

use std::path::Path;

use anyhow::Context;
use asciilarp::{AsciiLarp, Frame, Settings};
use image::ExtendedColorType;
use mwp_media::{probe_path, DecoderHandle, DecoderMsg, Probe, RawFrame};

pub struct RenderRequest<'a> {
    pub input: &'a Path,
    pub output: &'a Path,
    pub frames: u32,
    pub settings: Settings,
}

pub fn render_file(request: RenderRequest<'_>) -> anyhow::Result<usize> {
    std::fs::create_dir_all(request.output)?;
    let probe = probe_path(request.input)?;
    let mut renderer = AsciiLarp::new(request.settings.clone())?;
    let limit = request.frames.max(1) as usize;
    let mut saved = Vec::new();
    match probe {
        Probe::Video { width, height, .. } | Probe::Still { width, height } => {
            let (sample_w, sample_h) =
                asciilarp::decode_dimensions(width, height, &request.settings)?;
            if matches!(probe, Probe::Still { .. }) {
                let art = mwp_media::load_artwork(request.input.to_str().unwrap_or(""))?;
                let view = Frame::new(art.width, art.height, &art.rgb)?;
                renderer.push(view)?;
                saved.push(write_outputs(request.output, 0, &renderer)?);
            } else {
                let mut decoder = DecoderHandle::spawn(
                    request.input,
                    std::time::Duration::ZERO,
                    sample_w,
                    sample_h,
                )?;
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while saved.len() < limit && std::time::Instant::now() < deadline {
                    match decoder.try_recv() {
                        Some(DecoderMsg::Frame(frame)) => {
                            push_raw(&mut renderer, &frame)?;
                            saved.push(write_outputs(request.output, saved.len(), &renderer)?);
                        }
                        Some(DecoderMsg::Ended) => break,
                        Some(DecoderMsg::Error(err)) => return Err(anyhow::anyhow!(err)),
                        None => std::thread::sleep(std::time::Duration::from_millis(5)),
                    }
                }
            }
        }
        Probe::Audio { .. } => {
            return Err(anyhow::anyhow!("audio files have no frames to render"));
        }
        Probe::Empty => return Err(anyhow::anyhow!("ffprobe found no usable streams")),
    }
    if saved.len() > 1 {
        write_sheet(request.output, &saved)?;
    }
    if saved.is_empty() {
        return Err(anyhow::anyhow!("ffmpeg produced no frames"));
    }
    Ok(saved.len())
}

fn push_raw(renderer: &mut AsciiLarp, frame: &RawFrame) -> anyhow::Result<()> {
    let view = Frame::new(frame.width, frame.height, &frame.rgb)?;
    renderer.push(view)?;
    Ok(())
}

fn write_outputs(dir: &Path, index: usize, renderer: &AsciiLarp) -> anyhow::Result<Vec<u8>> {
    let raster = renderer.raster()?;
    let png = dir.join(format!("frame-{index:03}.png"));
    image::save_buffer(
        &png,
        &raster.rgb,
        raster.width,
        raster.height,
        ExtendedColorType::Rgb8,
    )
    .with_context(|| format!("writing {}", png.display()))?;
    if index == 0 {
        let ansi = dir.join("frame-000.ansi.txt");
        std::fs::write(&ansi, renderer.ansi()?)?;
    }
    Ok(raster.rgb)
}

fn write_sheet(dir: &Path, frames: &[Vec<u8>]) -> anyhow::Result<()> {
    let first = image::load_from_memory_with_format(
        &std::fs::read(dir.join("frame-000.png"))?,
        image::ImageFormat::Png,
    )?;
    let thumb_h = 160u32;
    let scale = thumb_h as f32 / first.height() as f32;
    let thumb_w = ((first.width() as f32) * scale).round().max(1.0) as u32;
    let mut sheet = image::RgbImage::new(thumb_w * frames.len() as u32, thumb_h);
    for (index, _) in frames.iter().enumerate() {
        let path = dir.join(format!("frame-{index:03}.png"));
        let image = image::open(&path)?.into_rgb8();
        let thumb = image::imageops::resize(
            &image,
            thumb_w,
            thumb_h,
            image::imageops::FilterType::Nearest,
        );
        image::imageops::overlay(&mut sheet, &thumb, (index as u32 * thumb_w) as i64, 0);
    }
    sheet.save(dir.join("sheet.png"))?;
    Ok(())
}
