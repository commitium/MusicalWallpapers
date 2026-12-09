//! Identify audio, still images, and motion video with ffprobe.
//!
//! A single-frame video stream (a JPEG in a container, or an attached cover)
//! is a still image, not an animation. asciiLarp video mode is reserved for
//! streams that actually change.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("ffprobe is not installed or not executable")]
    Missing,
    #[error("ffprobe failed: {0}")]
    Failed(String),
    #[error("ffprobe returned no JSON: {0}")]
    BadJson(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    Video {
        width: u32,
        height: u32,
        duration: Option<Duration>,
    },
    Audio {
        duration: Option<Duration>,
    },
    Still {
        width: u32,
        height: u32,
    },
    Empty,
}

pub fn probe_path(path: &Path) -> Result<Probe, ProbeError> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
            "--",
        ])
        .arg(path)
        .output()
        .map_err(|_| ProbeError::Missing)?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(ProbeError::Failed(err.trim().to_string()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    probe_command_output(&text).map_err(|e| ProbeError::BadJson(e.to_string()))
}

pub fn probe_command_output(json: &str) -> Result<Probe, serde_json::Error> {
    let value: Value = serde_json::from_str(json)?;
    Ok(classify_probe(&value))
}

fn classify_probe(value: &Value) -> Probe {
    let streams = value
        .get("streams")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let format_duration = value
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(as_seconds);

    let mut audio: Option<Duration> = None;
    let mut still: Option<(u32, u32)> = None;
    let mut video: Option<(u32, u32, Option<Duration>)> = None;

    for stream in &streams {
        let codec_type = stream
            .get("codec_type")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if codec_type == "audio" && audio.is_none() {
            audio = Some(
                stream
                    .get("duration")
                    .and_then(as_seconds)
                    .or(format_duration)
                    .unwrap_or(Duration::ZERO),
            );
            continue;
        }
        if codec_type != "video" {
            continue;
        }
        if attached_pic(stream) {
            if still.is_none() {
                still = Some((dim(stream, "width"), dim(stream, "height")));
            }
            continue;
        }
        let width = dim(stream, "width");
        let height = dim(stream, "height");
        let frames = stream.get("nb_frames").and_then(as_u64);
        let duration = stream
            .get("duration")
            .and_then(as_seconds)
            .or(format_duration);
        let codec = stream
            .get("codec_name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if is_motion(codec, frames, duration) && width > 0 && height > 0 {
            video = Some((width, height, duration));
            break;
        } else if still.is_none() && width > 0 && height > 0 {
            still = Some((width, height));
        }
    }

    if let Some((width, height, duration)) = video {
        Probe::Video {
            width,
            height,
            duration,
        }
    } else if let Some(duration) = audio {
        let _ = still;
        Probe::Audio {
            duration: Some(duration),
        }
    } else if let Some((width, height)) = still {
        Probe::Still { width, height }
    } else {
        Probe::Empty
    }
}

fn is_motion(codec: &str, frames: Option<u64>, duration: Option<Duration>) -> bool {
    if matches!(frames, Some(n) if n <= 1) {
        return false;
    }
    if matches!(codec, "png" | "mjpeg" | "webp" | "bmp" | "jpeg") && frames.unwrap_or(1) <= 1 {
        return false;
    }
    if let Some(n) = frames {
        return n > 1;
    }
    match duration {
        Some(d) => d > Duration::from_millis(200),
        None => !matches!(codec, "png" | "mjpeg" | "webp" | "bmp" | "jpeg"),
    }
}

fn attached_pic(stream: &Value) -> bool {
    stream
        .get("disposition")
        .and_then(|d| d.get("attached_pic"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        == 1
}

fn dim(stream: &Value, key: &str) -> u32 {
    stream.get(key).and_then(as_u64).unwrap_or(0) as u32
}

fn as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
        Value::String(s) if s != "N/A" => s.parse().ok(),
        _ => None,
    }
}

fn as_seconds(value: &Value) -> Option<Duration> {
    let seconds = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.parse().ok()?,
        _ => return None,
    };
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(seconds))
}

pub fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    if decoded.is_empty() {
        return None;
    }
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) =
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_jpeg_stream_is_not_video() {
        let json = r#"{
            "streams": [{
                "codec_type": "video",
                "codec_name": "mjpeg",
                "width": 100,
                "height": 100,
                "nb_frames": "1",
                "duration": "0.040000",
                "disposition": {"attached_pic": 0}
            }]
        }"#;
        assert!(matches!(
            probe_command_output(json).unwrap(),
            Probe::Still { .. }
        ));
    }

    #[test]
    fn attached_cover_plus_audio_is_audio() {
        let json = r#"{
            "format": {"duration": "180.0"},
            "streams": [
                {
                    "codec_type": "video",
                    "codec_name": "mjpeg",
                    "width": 500,
                    "height": 500,
                    "nb_frames": "1",
                    "disposition": {"attached_pic": 1}
                },
                {"codec_type": "audio", "duration": "180.0"}
            ]
        }"#;
        assert!(matches!(
            probe_command_output(json).unwrap(),
            Probe::Audio { .. }
        ));
    }

    #[test]
    fn motion_video_reports_size() {
        let json = r#"{
            "streams": [{
                "codec_type": "video",
                "codec_name": "h264",
                "width": 320,
                "height": 180,
                "nb_frames": "16",
                "duration": "1.0",
                "disposition": {"attached_pic": 0}
            }]
        }"#;
        match probe_command_output(json).unwrap() {
            Probe::Video { width, height, .. } => {
                assert_eq!((width, height), (320, 180));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn file_url_decodes_spaces() {
        let path = file_url_to_path("file:///home/me/my%20video.mp4").unwrap();
        assert_eq!(path, PathBuf::from("/home/me/my video.mp4"));
    }
}
