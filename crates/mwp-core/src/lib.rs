//! Shared configuration, the 24 FPS playback clock, and the daemon IPC types.
//!
//! Media detection, frame decoding, and display backends live in their own
//! crates. This crate is the contract they meet at.

mod sync;

pub use sync::{
    frames_between, needs_seek, player_jumped, FrameClock, FOLLOW_SEEK_GAP_US, SEEK_GAP_US,
};

use asciilarp::Settings as AsciiLarpSettings;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to parse {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error(transparent)]
    AsciiLarp(#[from] asciilarp::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Auto,
    Video,
    Music,
    Static,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Video => "video",
            Self::Music => "music",
            Self::Static => "static",
        }
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffectiveMode {
    Video,
    Music,
    Idle,
}

impl EffectiveMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Music => "music",
            Self::Idle => "idle",
        }
    }
}

/// What the daemon should draw right now.
///
/// `auto` prefers accessible video frames, then artwork, then the idle
/// wallpaper. Forced modes do not invent a picture the source cannot provide.
pub fn resolve_mode(mode: Mode, has_video_frames: bool, has_artwork: bool) -> EffectiveMode {
    match mode {
        Mode::Static => EffectiveMode::Idle,
        Mode::Video => {
            if has_video_frames {
                EffectiveMode::Video
            } else {
                EffectiveMode::Idle
            }
        }
        Mode::Music => {
            if has_artwork {
                EffectiveMode::Music
            } else {
                EffectiveMode::Idle
            }
        }
        Mode::Auto => {
            if has_video_frames {
                EffectiveMode::Video
            } else if has_artwork {
                EffectiveMode::Music
            } else {
                EffectiveMode::Idle
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Auto,
    Wayland,
    X11,
    Headless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperFit {
    Fit,
    Fill,
    Center,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ModeSection {
    pub default: Mode,
}

impl Default for ModeSection {
    fn default() -> Self {
        Self {
            default: Mode::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DisplaySection {
    pub backend: BackendKind,
    pub pause_on_fullscreen: bool,
    /// Directory for `backend = "headless"`. Empty uses the runtime directory.
    pub headless_dir: String,
}

impl Default for DisplaySection {
    fn default() -> Self {
        Self {
            backend: BackendKind::Auto,
            pause_on_fullscreen: true,
            headless_dir: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct IdleSection {
    /// Image drawn as itself (not through asciiLarp) when playback stops.
    pub wallpaper: String,
    pub wallpaper_fit: WallpaperFit,
    /// Shell command run instead of drawing `wallpaper`, so another wallpaper
    /// tool can take the screen back. Empty means unused.
    pub restore_command: String,
}

impl Default for IdleSection {
    fn default() -> Self {
        Self {
            wallpaper: String::new(),
            wallpaper_fit: WallpaperFit::Fill,
            restore_command: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MediaSection {
    pub poll_ms: u64,
    /// mpv `--input-ipc-server` path. Empty tries the usual runtime path if it exists.
    pub mpv_socket: String,
    /// yt-dlp used only for YouTube page URLs. Empty means `yt-dlp` on `PATH`.
    pub yt_dlp: String,
    pub browser_stale_ms: u64,
    /// Optional file played when the daemon starts. Cleared when it ends.
    pub local_video: String,
}

impl Default for MediaSection {
    fn default() -> Self {
        Self {
            poll_ms: 400,
            mpv_socket: String::new(),
            yt_dlp: String::new(),
            browser_stale_ms: 3000,
            local_video: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AudioSection {
    /// Read the default PipeWire sink monitor while music mode is active.
    /// This does not play the stream. Off unless explicitly enabled.
    pub reactive: bool,
}

impl Default for AudioSection {
    fn default() -> Self {
        Self { reactive: false }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub mode: ModeSection,
    pub asciilarp: AsciiLarpSettings,
    pub display: DisplaySection,
    pub idle: IdleSection,
    pub media: MediaSection,
    pub audio: AudioSection,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: ModeSection::default(),
            asciilarp: AsciiLarpSettings::default(),
            display: DisplaySection::default(),
            idle: IdleSection::default(),
            media: MediaSection::default(),
            audio: AudioSection::default(),
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        self.asciilarp.validate()?;
        Ok(())
    }

    pub fn poll_interval(&self) -> Duration {
        Duration::from_millis(self.media.poll_ms.max(100))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigOrigin {
    Defaults,
    File(PathBuf),
}

pub fn load_config(path: Option<&Path>) -> Result<(Config, ConfigOrigin), Error> {
    let Some(path) = path else {
        return Ok((Config::default(), ConfigOrigin::Defaults));
    };
    let text = fs::read_to_string(path).map_err(|source| Error::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let config: Config = toml::from_str(&text).map_err(|source| Error::Parse {
        path: path.to_path_buf(),
        source,
    })?;
    config.validate()?;
    Ok((config, ConfigOrigin::File(path.to_path_buf())))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserUpdate {
    pub kind: String,
    pub title: String,
    pub page_url: String,
    pub current_src: String,
    pub paused: bool,
    #[serde(default)]
    pub current_time_ms: u64,
    #[serde(default)]
    pub video_width: u32,
    #[serde(default)]
    pub video_height: u32,
    #[serde(default)]
    pub poster: String,
}

fn default_loop() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    Reload,
    Stop,
    SetMode {
        mode: Mode,
    },
    Play {
        path: String,
        #[serde(default)]
        audio: bool,
        #[serde(default = "default_loop")]
        loop_playback: bool,
    },
    BrowserUpdate {
        payload: BrowserUpdate,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub running: bool,
    pub pid: u32,
    pub mode: String,
    pub effective: String,
    pub backend: String,
    pub media_player: String,
    pub media_title: String,
    pub media_kind: String,
    pub frame_source: String,
    pub frames_presented: u64,
    pub frames_dropped: u64,
    pub fps: u32,
    pub monitors: u32,
    pub fullscreen_paused: bool,
    pub audio_reactive: String,
    pub message: String,
}

impl Status {
    pub fn stopped() -> Self {
        Self {
            running: false,
            pid: 0,
            mode: "auto".into(),
            effective: "idle".into(),
            backend: "none".into(),
            media_player: String::new(),
            media_title: String::new(),
            media_kind: "none".into(),
            frame_source: String::new(),
            frames_presented: 0,
            frames_dropped: 0,
            fps: asciilarp::FPS,
            monitors: 0,
            fullscreen_paused: false,
            audio_reactive: "off".into(),
            message: "daemon is not running".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub status: Option<Status>,
    /// Ask the browser extension to pause (`true`) or resume (`false`) the page video.
    #[serde(default)]
    pub browser_hold: bool,
}

pub fn encode_request(request: &Request) -> Result<String, Error> {
    Ok(serde_json::to_string(request)?)
}

pub fn decode_request(line: &str) -> Result<Request, Error> {
    Ok(serde_json::from_str(line.trim())?)
}

pub fn encode_response(response: &Response) -> Result<String, Error> {
    Ok(serde_json::to_string(response)?)
}

pub fn decode_response(line: &str) -> Result<Response, Error> {
    Ok(serde_json::from_str(line.trim())?)
}

/// Native messaging uses a little-endian u32 length prefix.
pub fn decode_native_message(buf: &[u8]) -> Result<Option<(serde_json::Value, usize)>, Error> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if len > 1024 * 1024 {
        return Err(Error::Json(serde_json::Error::io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "native message exceeds 1 MiB",
        ))));
    }
    if buf.len() < 4 + len {
        return Ok(None);
    }
    let value = serde_json::from_slice(&buf[4..4 + len])?;
    Ok(Some((value, 4 + len)))
}

pub fn encode_native_message(value: &serde_json::Value) -> Result<Vec<u8>, Error> {
    let body = serde_json::to_vec(value)?;
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn mode_resolution_matches_what_the_source_can_show() {
        assert_eq!(resolve_mode(Mode::Auto, true, true), EffectiveMode::Video);
        assert_eq!(resolve_mode(Mode::Auto, false, true), EffectiveMode::Music);
        assert_eq!(resolve_mode(Mode::Auto, false, false), EffectiveMode::Idle);
        assert_eq!(resolve_mode(Mode::Video, false, true), EffectiveMode::Idle);
        assert_eq!(resolve_mode(Mode::Music, true, false), EffectiveMode::Idle);
        assert_eq!(resolve_mode(Mode::Music, false, true), EffectiveMode::Music);
        assert_eq!(resolve_mode(Mode::Static, true, true), EffectiveMode::Idle);
    }

    #[test]
    fn example_config_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/config.toml");
        let (config, origin) = load_config(Some(&path)).unwrap();
        assert!(matches!(origin, ConfigOrigin::File(_)));
        assert_eq!(config.mode.default, Mode::Auto);
        assert_eq!(config.asciilarp.columns, 120);
        assert!(!config.audio.reactive);
        assert_eq!(config.display.backend, BackendKind::Auto);
    }

    #[test]
    fn unknown_config_keys_are_rejected() {
        let err = toml::from_str::<Config>("telemetry = true").unwrap_err();
        assert!(err.to_string().contains("telemetry") || err.to_string().contains("unknown"));
    }

    #[test]
    fn ipc_and_native_framing_roundtrip() {
        let request = Request::SetMode { mode: Mode::Music };
        let line = encode_request(&request).unwrap();
        assert_eq!(decode_request(&line).unwrap(), request);
        let response = Response {
            ok: true,
            error: String::new(),
            status: Some(Status::stopped()),
            browser_hold: false,
        };
        let encoded = encode_response(&response).unwrap();
        assert_eq!(decode_response(&encoded).unwrap(), response);

        let value = serde_json::json!({"kind": "none"});
        let bytes = encode_native_message(&value).unwrap();
        let (decoded, used) = decode_native_message(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(decoded, value);
        assert!(decode_native_message(&bytes[..3]).unwrap().is_none());
    }

    #[test]
    fn clock_drops_only_frames_whose_window_has_ended() {
        let origin = Instant::now();
        let opened = Duration::from_nanos(1_000_000_000 / 24 + 1);
        let mut clock = FrameClock::new(origin);
        assert_eq!(clock.frames_to_drop(origin), 0);
        assert_eq!(clock.frames_to_drop(origin + FrameClock::period()), 0);
        assert_eq!(clock.frames_to_drop(origin + opened), 1);
        assert_eq!(clock.frames_to_drop(origin + opened * 5), 5);
        for _ in 0..5 {
            clock.advance();
        }
        assert_eq!(clock.index(), 5);
        assert_eq!(clock.frames_to_drop(origin + opened * 5), 0);
        assert_eq!(
            clock.deadline(),
            origin + Duration::from_nanos(5 * 1_000_000_000 / 24)
        );
        assert_eq!(frames_between(0, 1_000_000), 24);
        assert!(needs_seek(0, 600_000));
        assert!(!needs_seek(0, 100_000));
        assert!(needs_seek(1_000_000, 0));
        assert!(!player_jumped(1_000_000, 1_400_000));
        assert!(player_jumped(0, 2_500_000));
    }
}
