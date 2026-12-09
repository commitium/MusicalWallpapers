use super::{Error, Wallpaper};
use asciilarp::{Raster, Rgb};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub struct HeadlessBackend {
    dir: PathBuf,
    index: u64,
    background: Rgb,
    hidden: bool,
}

impl HeadlessBackend {
    pub fn create(dir: PathBuf, background: Rgb) -> Result<Self, Error> {
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            index: 0,
            background,
            hidden: false,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.dir
    }
}

impl Wallpaper for HeadlessBackend {
    fn name(&self) -> &'static str {
        "headless"
    }

    fn monitor_count(&self) -> usize {
        1
    }

    fn present(&mut self, raster: &Raster) -> Result<(), Error> {
        if self.hidden {
            return Ok(());
        }
        self.index += 1;
        let path = self.dir.join(format!("frame-{:06}.ppm", self.index));
        write_ppm(&path, &raster.rgb, raster.width, raster.height)?;
        let latest = self.dir.join("latest.ppm");
        write_ppm(&latest, &raster.rgb, raster.width, raster.height)?;
        if self.index > 32 {
            let old = self.dir.join(format!("frame-{:06}.ppm", self.index - 32));
            let _ = fs::remove_file(old);
        }
        let _ = self.background;
        Ok(())
    }

    fn fullscreen(&mut self) -> Result<bool, Error> {
        Ok(false)
    }

    fn poll_fd(&self) -> Option<std::os::fd::RawFd> {
        None
    }

    fn dispatch(&mut self) -> Result<(), Error> {
        Ok(())
    }

    fn hide(&mut self) -> Result<(), Error> {
        self.hidden = true;
        Ok(())
    }

    fn canvas_size(&self) -> Option<(u32, u32)> {
        None
    }
}

pub fn write_ppm(path: &Path, rgb: &[u8], width: u32, height: u32) -> Result<(), Error> {
    let expect = width as usize * height as usize * 3;
    if rgb.len() != expect {
        return Err(Error::Backend(format!(
            "PPM length {} does not match {width}x{height}",
            rgb.len()
        )));
    }
    let mut file = File::create(path)?;
    write!(file, "P6\n{width} {height}\n255\n")?;
    file.write_all(rgb)?;
    file.sync_all()?;
    Ok(())
}

pub fn read_ppm(path: &Path) -> Result<(u32, u32, Vec<u8>), Error> {
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    let header_end = bytes
        .windows(1)
        .scan(0u8, |newlines, window| {
            if window[0] == b'\n' {
                *newlines += 1;
            }
            Some((*newlines, window.as_ptr() as usize))
        })
        .find(|(newlines, _)| *newlines == 3);
    let _ = header_end;
    let text_end = find_third_newline(&bytes).ok_or_else(|| Error::Backend("short PPM".into()))?;
    let header =
        std::str::from_utf8(&bytes[..text_end]).map_err(|err| Error::Backend(err.to_string()))?;
    let mut lines = header.lines();
    let magic = lines.next().unwrap_or("");
    if magic != "P6" {
        return Err(Error::Backend(format!("expected P6, got {magic}")));
    }
    let dims = lines.next().unwrap_or("");
    let mut dims = dims.split_whitespace();
    let width: u32 = dims
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| Error::Backend("bad PPM width".into()))?;
    let height: u32 = dims
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| Error::Backend("bad PPM height".into()))?;
    let rgb = bytes[text_end + 1..].to_vec();
    Ok((width, height, rgb))
}

fn find_third_newline(bytes: &[u8]) -> Option<usize> {
    let mut seen = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            seen += 1;
            if seen == 3 {
                return Some(index);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ppm_roundtrip() {
        let path = std::env::temp_dir().join(format!("mwp-{}.ppm", std::process::id()));
        write_ppm(&path, &[10, 20, 30, 40, 50, 60], 2, 1).unwrap();
        let (w, h, rgb) = read_ppm(&path).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgb, vec![10, 20, 30, 40, 50, 60]);
        let _ = std::fs::remove_file(&path);
    }
}
