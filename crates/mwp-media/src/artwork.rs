//! Load album art or a still image into RGB24.
//!
//! `file://` URLs from MPRIS are the common Spotify and VLC case. HTTPS URLs
//! are fetched with a 5 second timeout and an 8 MiB cap.

use image::ImageFormat;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum ArtError {
    #[error("artwork is not a regular file")]
    NotAFile,
    #[error("artwork is larger than 8 MiB")]
    TooLarge,
    #[error("failed to read artwork: {0}")]
    Io(String),
    #[error("artwork is not a JPEG or PNG: {0}")]
    Decode(String),
}

#[derive(Debug, Clone)]
pub struct Artwork {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

pub fn load_artwork(location: &str) -> Result<Artwork, ArtError> {
    let bytes = if let Some(path) = crate::probe::file_url_to_path(location) {
        read_file(&path)?
    } else if !location.contains("://") {
        read_file(Path::new(location))?
    } else if location.starts_with("http://") || location.starts_with("https://") {
        fetch_http(location)?
    } else {
        return Err(ArtError::Io(format!("unsupported artwork URL {location}")));
    };
    decode_image(&bytes)
}

fn read_file(path: &Path) -> Result<Vec<u8>, ArtError> {
    let meta = std::fs::metadata(path).map_err(|err| ArtError::Io(err.to_string()))?;
    if !meta.is_file() {
        return Err(ArtError::NotAFile);
    }
    if meta.len() > 8 * 1024 * 1024 {
        return Err(ArtError::TooLarge);
    }
    std::fs::read(path).map_err(|err| ArtError::Io(err.to_string()))
}

fn fetch_http(url: &str) -> Result<Vec<u8>, ArtError> {
    let response = ureq::get(url)
        .timeout(Duration::from_secs(5))
        .call()
        .map_err(|err| ArtError::Io(err.to_string()))?;
    let mut reader = response.into_reader().take(8 * 1024 * 1024 + 1);
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|err| ArtError::Io(err.to_string()))?;
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(ArtError::TooLarge);
    }
    Ok(bytes)
}

fn decode_image(bytes: &[u8]) -> Result<Artwork, ArtError> {
    let format = image::guess_format(bytes).map_err(|err| ArtError::Decode(err.to_string()))?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err(ArtError::Decode(format!(
            "format {format:?} is not supported"
        )));
    }
    let image = image::load_from_memory(bytes).map_err(|err| ArtError::Decode(err.to_string()))?;
    let rgba = image.to_rgb8();
    Ok(Artwork {
        width: rgba.width(),
        height: rgba.height(),
        rgb: rgba.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_png() {
        let path = std::env::temp_dir().join(format!("mwp-art-{}.png", std::process::id()));
        let mut img = image::RgbImage::new(4, 2);
        for pixel in img.pixels_mut() {
            *pixel = image::Rgb([1, 2, 3]);
        }
        img.save(&path).unwrap();
        let art = load_artwork(path.to_str().unwrap()).unwrap();
        assert_eq!((art.width, art.height), (4, 2));
        assert_eq!(&art.rgb[..3], &[1, 2, 3]);
        let _ = std::fs::remove_file(&path);
    }
}
