//! Decode video with ffmpeg and hand frames to the renderer one at a time.
//!
//! The reader thread blocks on ffmpeg's stdout and on a one-frame channel.
//! ffmpeg is started with `-an`, so this process does not open an audio
//! device. When the consumer falls behind it discards frames; the channel
//! never holds more than one.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use asciilarp::FRAME_PERIOD_US;

#[derive(Debug, Clone)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub pts_us: u64,
}

pub enum DecoderMsg {
    Frame(RawFrame),
    Error(String),
    Ended,
}

pub struct DecoderHandle {
    rx: Option<std::sync::mpsc::Receiver<DecoderMsg>>,
    notify: UnixStream,
    child: Arc<Mutex<Option<Child>>>,
    thread: Option<JoinHandle<()>>,
    start_us: u64,
    consumed: u64,
}

impl DecoderHandle {
    pub fn spawn(path: &Path, start: Duration, width: u32, height: u32) -> std::io::Result<Self> {
        let args = ffmpeg_args(path, start, width, height, true);
        spawn_with_args(&args, start)
    }

    /// Keyframe seek. Used when a player jumps, so ffmpeg does not decode
    /// from the start of the file before the wallpaper can move again.
    pub fn spawn_fast(
        path: &Path,
        start: Duration,
        width: u32,
        height: u32,
    ) -> std::io::Result<Self> {
        let args = ffmpeg_args(path, start, width, height, false);
        spawn_with_args(&args, start)
    }

    pub fn try_recv(&mut self) -> Option<DecoderMsg> {
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(msg) => {
                if matches!(msg, DecoderMsg::Frame(_)) {
                    self.consumed = self.consumed.saturating_add(1);
                }
                Some(msg)
            }
            Err(_) => None,
        }
    }

    pub fn next_pts_us(&self) -> u64 {
        self.start_us
            .saturating_add(FRAME_PERIOD_US.saturating_mul(self.consumed))
    }

    pub fn notify_fd(&self) -> std::os::fd::RawFd {
        use std::os::unix::io::AsRawFd;
        self.notify.as_raw_fd()
    }

    pub fn drain_notify(&mut self) {
        let mut buf = [0u8; 64];
        loop {
            match self.notify.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => continue,
            }
        }
    }
}

impl Drop for DecoderHandle {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        self.rx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn ffmpeg_args(
    path: &Path,
    start: Duration,
    width: u32,
    height: u32,
    accurate_seek: bool,
) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
    ];
    let ss = format!("{:.3}", start.as_secs_f64());
    let path_s = path.to_string_lossy().into_owned();
    let http = path_s.starts_with("http://") || path_s.starts_with("https://");
    if start > Duration::ZERO && (!accurate_seek || http) {
        args.push("-ss".into());
        args.push(ss.clone());
    }
    args.push("-i".into());
    args.push(path_s);
    if start > Duration::ZERO && accurate_seek && !http {
        args.push("-ss".into());
        args.push(ss);
    }
    args.extend([
        "-an".into(),
        "-vf".into(),
        format!("fps=16,scale={width}:{height}:flags=area"),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgb24".into(),
        "pipe:1".into(),
    ]);
    args
}

fn spawn_with_args(args: &[String], start: Duration) -> std::io::Result<DecoderHandle> {
    let mut child = Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "ffmpeg stdout missing"))?;
    let stderr = child.stderr.take();
    let child = Arc::new(Mutex::new(Some(child)));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let (notify_reader, mut notify_writer) = UnixStream::pair()?;
    notify_reader.set_nonblocking(true)?;
    notify_writer.set_nonblocking(true)?;
    let width = parse_scale(args).0;
    let height = parse_scale(args).1;
    let thread = thread::Builder::new()
        .name("mwp-ffmpeg".into())
        .spawn(move || {
            let mut stdout = stdout;
            let frame_len = width as usize * height as usize * 3;
            let mut index = 0u64;
            let start_us = duration_us(start);
            loop {
                let mut rgb = vec![0u8; frame_len];
                match read_full(&mut stdout, &mut rgb) {
                    Ok(true) => {
                        let frame = RawFrame {
                            width,
                            height,
                            rgb,
                            pts_us: start_us.saturating_add(FRAME_PERIOD_US.saturating_mul(index)),
                        };
                        index += 1;
                        if tx.send(DecoderMsg::Frame(frame)).is_err() {
                            break;
                        }
                        let _ = notify_writer.write(&[1]);
                    }
                    Ok(false) => {
                        let _ = tx.send(DecoderMsg::Ended);
                        let _ = notify_writer.write(&[1]);
                        break;
                    }
                    Err(err) => {
                        let mut detail = err.to_string();
                        if let Some(mut stderr) = stderr {
                            let mut extra = String::new();
                            let _ = stderr.read_to_string(&mut extra);
                            if !extra.trim().is_empty() {
                                detail = extra.trim().to_string();
                            }
                        }
                        let _ = tx.send(DecoderMsg::Error(detail));
                        let _ = notify_writer.write(&[1]);
                        break;
                    }
                }
            }
        })?;
    Ok(DecoderHandle {
        rx: Some(rx),
        notify: notify_reader,
        child,
        thread: Some(thread),
        start_us: duration_us(start),
        consumed: 0,
    })
}

fn parse_scale(args: &[String]) -> (u32, u32) {
    for arg in args {
        if let Some(rest) = arg.strip_prefix("fps=16,scale=") {
            let dims = rest.split(':').next().unwrap_or("");
            let mut parts = rest.split(':');
            let w: u32 = parts.next().unwrap_or("0").parse().unwrap_or(0);
            let h: u32 = parts.next().unwrap_or("0").parse().unwrap_or(0);
            let _ = dims;
            if w > 0 && h > 0 {
                return (w, h);
            }
        }
    }
    (0, 0)
}

fn duration_us(duration: Duration) -> u64 {
    duration.as_micros().min(u128::from(u64::MAX)) as u64
}

fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "ffmpeg closed the pipe in the middle of a frame",
                ))
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}

/// Resolve a YouTube page to one media URL. The format list prefers a single
/// stream at or below 480p so ffmpeg does not decode a full-resolution file.
pub fn resolve_youtube(binary: &Path, page_url: &str) -> Result<String, String> {
    let output = Command::new(binary)
        .args([
            "--no-playlist",
            "--no-warnings",
            "-f",
            "b[height<=480]/bv*[height<=480]/b/bv*",
            "-g",
            "--",
            page_url,
        ])
        .output()
        .map_err(|err| format!("yt-dlp is not runnable ({err})"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(if err.trim().is_empty() {
            format!("yt-dlp exited {}", output.status)
        } else {
            err.trim().to_string()
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let url = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    if url.starts_with("http://") || url.starts_with("https://") {
        Ok(url.trim().to_string())
    } else {
        Err("yt-dlp did not return a media URL".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_seek_is_accurate_and_drops_audio() {
        let args = ffmpeg_args(
            Path::new("/tmp/clip.mp4"),
            Duration::from_secs(3),
            320,
            180,
            true,
        );
        let joined = args.join(" ");
        assert!(joined.contains("-an"));
        assert!(joined.contains("fps=16"));
        assert!(joined.contains("scale=320:180"));
        let ss_after = joined.find("-i /tmp/clip.mp4 -ss 3.000");
        assert!(ss_after.is_some(), "{joined}");
    }

    #[test]
    fn http_seek_is_before_input() {
        let args = ffmpeg_args(
            Path::new("https://example.com/a.mp4"),
            Duration::from_millis(1500),
            160,
            90,
            true,
        );
        let joined = args.join(" ");
        assert!(joined.contains("-ss 1.500 -i https://example.com/a.mp4"));
        assert!(!joined.contains("-i https://example.com/a.mp4 -ss"));
    }
}
