//! Download a remote video with yt-dlp before the wallpaper plays it.
//!
//! The daemon starts this process, holds playback, and only opens ffmpeg
//! after the file is complete. A partial MP4 usually has no playable index
//! yet, so playing it early stutters.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Debug)]
pub struct VideoDownload {
    child: Option<Child>,
    output: PathBuf,
    url: String,
}

pub enum DownloadPoll {
    Running,
    Ready(PathBuf),
    Failed(String),
}

impl VideoDownload {
    pub fn spawn(binary: &Path, url: &str, output: &Path) -> std::io::Result<Self> {
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let child = Command::new(binary)
            .args(ytdlp_download_args(output, url))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        Ok(Self {
            child: Some(child),
            output: output.to_path_buf(),
            url: url.to_string(),
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn poll(&mut self) -> DownloadPoll {
        let Some(child) = self.child.as_mut() else {
            return if self.output.is_file() {
                DownloadPoll::Ready(self.output.clone())
            } else {
                DownloadPoll::Failed("yt-dlp is not running".into())
            };
        };
        match child.try_wait() {
            Ok(None) => DownloadPoll::Running,
            Ok(Some(status)) if status.success() && self.output.is_file() => {
                self.child = None;
                DownloadPoll::Ready(self.output.clone())
            }
            Ok(Some(status)) => {
                let detail = read_stderr(child);
                self.child = None;
                DownloadPoll::Failed(if detail.is_empty() {
                    format!("yt-dlp exited {status}")
                } else {
                    detail
                })
            }
            Err(err) => {
                self.child = None;
                DownloadPoll::Failed(err.to_string())
            }
        }
    }
}

impl Drop for VideoDownload {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub fn download_path(dir: &Path, url: &str) -> PathBuf {
    dir.join(format!("{}.mp4", url_key(url)))
}

pub fn ytdlp_download_args(output: &Path, url: &str) -> Vec<String> {
    vec![
        "--no-playlist".into(),
        "--no-warnings".into(),
        "--no-progress".into(),
        "-S".into(),
        "+size,+res".into(),
        "-f".into(),
        "b[filesize<=10M][height<=240]/b[filesize<=10M]/w[filesize<=10M]/b[height<=240]/w".into(),
        "--max-filesize".into(),
        "10M".into(),
        "--merge-output-format".into(),
        "mp4".into(),
        "-o".into(),
        output.display().to_string(),
        "--".into(),
        url.to_string(),
    ]
}

fn url_key(url: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in url.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn read_stderr(child: &mut Child) -> String {
    let Some(stderr) = child.stderr.as_mut() else {
        return String::new();
    };
    let mut text = String::new();
    let _ = stderr.read_to_string(&mut text);
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_command_writes_one_mp4_and_does_not_print_a_url() {
        let args = ytdlp_download_args(Path::new("/tmp/clip.mp4"), "https://youtu.be/abc");
        let joined = args.join(" ");
        assert!(joined.contains("--max-filesize 10M"));
        assert!(joined.contains("filesize<=10M"));
        assert!(joined.contains("--merge-output-format mp4"));
        assert!(joined.contains("-o /tmp/clip.mp4"));
        assert!(!args.iter().any(|arg| arg == "-g"));
        assert_eq!(
            download_path(Path::new("/tmp"), "https://youtu.be/abc"),
            download_path(Path::new("/tmp"), "https://youtu.be/abc")
        );
    }
}
