//! mpv's JSON IPC socket.
//!
//! mpv does not push frames over this socket. The properties below are enough
//! to tell audio from video and to seek a local ffmpeg decode to `time-pos`.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum MpvError {
    #[error("mpv socket is not available")]
    Unavailable,
    #[error("mpv IPC failed: {0}")]
    Io(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MpvSnapshot {
    pub path: String,
    pub title: String,
    pub paused: bool,
    pub idle: bool,
    pub video_format: Option<String>,
    pub position: Option<Duration>,
    pub speed: f64,
}

pub fn set_paused(socket: &Path, paused: bool) -> Result<(), MpvError> {
    if !socket.exists() {
        return Err(MpvError::Unavailable);
    }
    let mut stream = UnixStream::connect(socket).map_err(|_| MpvError::Unavailable)?;
    stream
        .set_read_timeout(Some(Duration::from_millis(250)))
        .map_err(|err| MpvError::Io(err.to_string()))?;
    let payload = json!({"command": ["set_property", "pause", paused], "request_id": 1});
    use std::io::Write;
    stream
        .write_all(format!("{payload}\n").as_bytes())
        .map_err(|err| MpvError::Io(err.to_string()))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|err| MpvError::Io(err.to_string()))?;
    let parsed: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
    if parsed.get("error").and_then(|v| v.as_str()) == Some("success") {
        Ok(())
    } else {
        Err(MpvError::Io(line))
    }
}

pub fn poll_mpv(socket: &Path) -> Result<Option<MpvSnapshot>, MpvError> {
    if !socket.exists() {
        return Err(MpvError::Unavailable);
    }
    let stream = UnixStream::connect(socket).map_err(|_| MpvError::Unavailable)?;
    stream
        .set_read_timeout(Some(Duration::from_millis(250)))
        .map_err(|err| MpvError::Io(err.to_string()))?;
    let mut reader = BufReader::new(stream);
    let path = property_string(&mut reader, 1, "path")?;
    if path.is_empty() {
        return Ok(None);
    }
    let idle = property_bool(&mut reader, 2, "idle-active").unwrap_or(false);
    if idle {
        return Ok(None);
    }
    let title = property_string(&mut reader, 3, "media-title").unwrap_or_else(|_| path.clone());
    let paused = property_bool(&mut reader, 4, "pause").unwrap_or(false);
    let video_format = match property_string(&mut reader, 5, "video-format") {
        Ok(value) if !value.is_empty() && value != "null" => Some(value),
        _ => None,
    };
    let position = property_f64(&mut reader, 6, "time-pos")
        .ok()
        .map(Duration::from_secs_f64);
    let speed = property_f64(&mut reader, 7, "speed").unwrap_or(1.0);
    Ok(Some(MpvSnapshot {
        path,
        title,
        paused,
        idle,
        video_format,
        position,
        speed,
    }))
}

fn property_string(
    reader: &mut BufReader<UnixStream>,
    id: u64,
    name: &str,
) -> Result<String, MpvError> {
    let value = command(reader, id, name)?;
    match value {
        Value::String(s) => Ok(s),
        Value::Null => Ok(String::new()),
        other => Ok(other.to_string()),
    }
}

fn property_bool(
    reader: &mut BufReader<UnixStream>,
    id: u64,
    name: &str,
) -> Result<bool, MpvError> {
    Ok(command(reader, id, name)?.as_bool().unwrap_or(false))
}

fn property_f64(reader: &mut BufReader<UnixStream>, id: u64, name: &str) -> Result<f64, MpvError> {
    let value = command(reader, id, name)?;
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|n| n as f64))
        .ok_or_else(|| MpvError::Io(format!("{name} was not a number")))
}

fn command(reader: &mut BufReader<UnixStream>, id: u64, name: &str) -> Result<Value, MpvError> {
    let payload = json!({"command": ["get_property", name], "request_id": id});
    reader
        .get_mut()
        .write_all(format!("{payload}\n").as_bytes())
        .map_err(|err| MpvError::Io(err.to_string()))?;
    let deadline = std::time::Instant::now() + Duration::from_millis(250);
    loop {
        if std::time::Instant::now() > deadline {
            return Err(MpvError::Io("timed out waiting for mpv".into()));
        }
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|err| MpvError::Io(err.to_string()))?;
        if line.is_empty() {
            return Err(MpvError::Io("mpv closed the socket".into()));
        }
        let parsed: Value =
            serde_json::from_str(&line).map_err(|err| MpvError::Io(err.to_string()))?;
        if parsed.get("request_id").and_then(|v| v.as_u64()) != Some(id) {
            continue;
        }
        let error = parsed.get("error").and_then(|v| v.as_str()).unwrap_or("");
        if error != "success" {
            return Err(MpvError::Io(format!("{name}: {error}")));
        }
        return Ok(parsed.get("data").cloned().unwrap_or(Value::Null));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn reads_properties_and_ignores_events() {
        let dir = std::env::temp_dir().join(format!("mwp-mpv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("mpv.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            for _ in 0..7 {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                let id = req.get("request_id").unwrap().as_u64().unwrap();
                let prop = req["command"][1].as_str().unwrap();
                if prop == "path" {
                    stream
                        .write_all(b"{\"event\":\"property-change\",\"id\":9}\n")
                        .unwrap();
                }
                let body = match prop {
                    "path" => r#"{"data":"/tmp/clip.mp4","error":"success"}"#.to_string(),
                    "idle-active" => r#"{"data":false,"error":"success"}"#.to_string(),
                    "media-title" => r#"{"data":"Clip","error":"success"}"#.to_string(),
                    "pause" => r#"{"data":false,"error":"success"}"#.to_string(),
                    "video-format" => r#"{"data":"h264","error":"success"}"#.to_string(),
                    "time-pos" => r#"{"data":1.5,"error":"success"}"#.to_string(),
                    "speed" => r#"{"data":1.0,"error":"success"}"#.to_string(),
                    _ => r#"{"error":"property not found"}"#.to_string(),
                };
                let mut value: Value = serde_json::from_str(&body).unwrap();
                value["request_id"] = json!(id);
                stream.write_all(format!("{value}\n").as_bytes()).unwrap();
            }
        });
        let snap = poll_mpv(&socket).unwrap().unwrap();
        server.join().unwrap();
        assert_eq!(snap.path, "/tmp/clip.mp4");
        assert_eq!(snap.title, "Clip");
        assert_eq!(snap.video_format.as_deref(), Some("h264"));
        assert_eq!(snap.position, Some(Duration::from_secs_f64(1.5)));
        assert!(!snap.paused);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
