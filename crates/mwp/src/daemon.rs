//! Foreground daemon loop.
//!
//! Service managers (systemd and runit) run `mwp start --foreground`. A manual
//! `mwp start` spawns that process in its own session. The loop sleeps on
//! `poll` until the next 24 FPS deadline, an IPC client, or a decoded frame.
//! It does not busy-wait. ffmpeg is started with `-an`, so the daemon never
//! plays the media's audio.

use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use asciilarp::{cover_crop, place_on_canvas, AsciiLarp, Frame, Raster, FPS};
use mwp_core::{
    player_jumped, BrowserUpdate, Config, EffectiveMode, FrameClock, Mode, Request, Response,
    Status,
};
use mwp_display::{connect, BackendKind, ConnectOptions, Wallpaper};
use mwp_media::{
    browser_is_fresh, browser_player, choose, classify_location, decode_dimensions, download_path,
    load_artwork, pause_playing, poll_mpris, poll_mpv, probe_path, resolve_youtube, resume_players,
    set_paused, AudioMonitor, AudioState, Candidates, Chosen, DecoderHandle, DecoderMsg,
    DownloadPoll, ExplicitPlay, FrameSource, MediaKind, Playback, PlayerSnapshot, Probe,
    RankSource, RawFrame, Soundtrack, VideoDownload,
};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::flag as signal_flag;

use crate::client::exchange;
use crate::paths::{self, pid_alive, read_pid};
use crate::which;

struct Active {
    player: String,
    title: String,
    kind: MediaKind,
    frames: FrameSource,
    artwork: Option<String>,
    position: Duration,
    observed_at: Instant,
    rate: f64,
    playback: Playback,
    video_size: Option<(u32, u32)>,
    source: RankSource,
}

impl Active {
    fn from_player(player: PlayerSnapshot, now: Instant) -> Self {
        Self {
            player: player.player,
            title: player.title,
            kind: player.kind,
            frames: player.frames,
            artwork: player.artwork,
            position: player.position.unwrap_or(Duration::ZERO),
            observed_at: now,
            rate: if player.rate.is_finite() && player.rate > 0.0 {
                player.rate
            } else {
                1.0
            },
            playback: player.playback,
            video_size: player.video_size,
            source: player.source,
        }
    }

    fn note_timing(
        &mut self,
        reported: Option<Duration>,
        now: Instant,
        rate: f64,
        playback: Playback,
    ) {
        if rate.is_finite() && rate > 0.0 {
            self.rate = rate;
        }
        self.playback = playback;
        let Some(reported) = reported else {
            return;
        };
        let estimated = self.estimated(now);
        let delta = estimated.abs_diff(reported);
        if delta > Duration::from_millis(250) || playback != Playback::Playing {
            self.position = reported;
            self.observed_at = now;
        }
    }

    fn estimated(&self, now: Instant) -> Duration {
        if self.playback != Playback::Playing {
            return self.position;
        }
        let elapsed = now.saturating_duration_since(self.observed_at);
        self.position.saturating_add(elapsed.mul_f64(self.rate))
    }

    fn key(&self) -> String {
        format!("{}:{}:{:?}", self.player, self.title, self.source)
    }
}

struct Engine {
    config: Config,
    config_path: Option<PathBuf>,
    mode: Mode,
    renderer: AsciiLarp,
    backend: Box<dyn Wallpaper>,
    explicit: Option<PathBuf>,
    active: Option<Active>,
    browser: Option<(BrowserUpdate, Instant)>,
    decoder: Option<DecoderHandle>,
    decoder_key: Option<String>,
    pending: Option<RawFrame>,
    clock: FrameClock,
    presented: u64,
    dropped: u64,
    last_poll: Instant,
    last_seek: Instant,
    art_key: Option<String>,
    art_drawn: Option<String>,
    idle_done: bool,
    message: String,
    audio: AudioMonitor,
    media_key: String,
    fullscreen_paused: bool,
    ytdlp: bool,
    held_pts: Option<u64>,
    youtube: Option<(String, String)>,
    fitted: Option<(u32, u32)>,
    download: Option<VideoDownload>,
    download_failed: Option<String>,
    downloaded: Vec<(String, PathBuf)>,
    decoder_start: Duration,
    play_audio: bool,
    soundtrack: Option<Soundtrack>,
    soundtrack_for: Option<String>,
    loop_playback: bool,
    browser_hold: bool,
    held_download: bool,
    held_mpris: Vec<String>,
    held_mpv: Option<PathBuf>,
    resume_at: Option<Duration>,
}

pub fn serve(config_path: Option<&Path>) -> anyhow::Result<()> {
    let (config, stored) = crate::load(config_path)?;
    let mut engine = Engine::start(config, stored)?;
    let stop = Arc::new(AtomicBool::new(false));
    let reload = Arc::new(AtomicBool::new(false));
    signal_flag::register(SIGTERM, Arc::clone(&stop))?;
    signal_flag::register(SIGINT, Arc::clone(&stop))?;
    signal_flag::register(SIGHUP, Arc::clone(&reload))?;
    sd_notify_ready();
    eprintln!(
        "mwp: MusicalWallpapers daemon ready ({})",
        engine.backend.name()
    );
    let listener = bind_listener()?;
    write_pid()?;
    while !stop.load(Ordering::Relaxed) {
        if reload.swap(false, Ordering::Relaxed) {
            engine.reload();
        }
        let timeout = engine.timeout();
        let mut polls = Vec::new();
        polls.push(libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        if let Some(decoder) = engine.decoder.as_ref() {
            polls.push(libc::pollfd {
                fd: decoder.notify_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        if let Some(fd) = engine.backend.poll_fd() {
            polls.push(libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
        }
        poll_wait(&mut polls, timeout)?;
        if polls
            .first()
            .is_some_and(|item| item.revents & libc::POLLIN != 0)
        {
            accept_clients(&listener, &mut engine, &stop, &reload);
        }
        if let Some(decoder) = engine.decoder.as_mut() {
            decoder.drain_notify();
        }
        engine.backend.dispatch().ok();
        engine.tick()?;
    }
    engine.shutdown();
    let _ = std::fs::remove_file(paths::socket_path());
    let _ = std::fs::remove_file(paths::pid_path());
    eprintln!("mwp: stopped");
    Ok(())
}

pub fn spawn_background(config: Option<PathBuf>) -> anyhow::Result<()> {
    if daemon_alive() {
        return Err(anyhow!(
            "MusicalWallpapers is already running (pid {})",
            read_pid().unwrap_or(0)
        ));
    }
    let exe = std::env::current_exe().context("finding the mwp executable")?;
    let mut cmd = Command::new(exe);
    cmd.arg("start").arg("--foreground");
    if let Some(path) = &config {
        cmd.arg("--config").arg(path);
    }
    let log_path = paths::log_path();
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    cmd.stdin(Stdio::null());
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        if let Ok(err_file) = file.try_clone() {
            cmd.stdout(Stdio::from(file)).stderr(Stdio::from(err_file));
        } else {
            cmd.stdout(Stdio::from(file)).stderr(Stdio::null());
        }
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }
    // SAFETY: setsid(2) is async-signal-safe and runs in the forked child
    // before exec, which is the contract of pre_exec.
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("spawning the daemon")?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if daemon_alive() {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            return Err(anyhow!(
                "daemon exited before it was ready ({status}). log: {}",
                log_path.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    Err(anyhow!(
        "timed out waiting for the daemon socket. log: {}",
        log_path.display()
    ))
}

pub fn stop_daemon(missing_ok: bool) -> anyhow::Result<()> {
    if !daemon_alive() {
        if missing_ok {
            return Ok(());
        }
        return Err(anyhow!("MusicalWallpapers is not running"));
    }
    let _ = exchange(&Request::Stop);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if !daemon_alive() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Some(pid) = read_pid() {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    if daemon_alive() {
        if let Some(pid) = read_pid() {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }
    }
    let _ = std::fs::remove_file(paths::socket_path());
    let _ = std::fs::remove_file(paths::pid_path());
    Ok(())
}

fn daemon_alive() -> bool {
    read_pid().is_some_and(pid_alive) && paths::socket_path().exists()
}

impl Engine {
    fn start(config: Config, config_path: Option<PathBuf>) -> anyhow::Result<Self> {
        let renderer = AsciiLarp::new(config.asciilarp.clone())?;
        let background = config.asciilarp.background_rgb()?;
        let headless = if config.display.headless_dir.is_empty() {
            paths::runtime_dir().join("frames")
        } else {
            PathBuf::from(&config.display.headless_dir)
        };
        std::fs::create_dir_all(paths::runtime_dir())?;
        let backend = connect(ConnectOptions {
            kind: map_backend(config.display.backend),
            headless_dir: Some(headless),
            background,
        })?;
        let explicit = {
            let path = config.media.local_video.trim();
            if path.is_empty() {
                None
            } else {
                Some(PathBuf::from(path))
            }
        };
        let ytdlp = which(if config.media.yt_dlp.is_empty() {
            "yt-dlp"
        } else {
            &config.media.yt_dlp
        })
        .is_some()
            || which("yt-dlp").is_some();
        Ok(Self {
            mode: config.mode.default,
            config,
            config_path,
            renderer,
            backend,
            explicit,
            active: None,
            browser: None,
            decoder: None,
            decoder_key: None,
            pending: None,
            clock: FrameClock::new(Instant::now()),
            presented: 0,
            dropped: 0,
            last_poll: Instant::now() - Duration::from_secs(10),
            last_seek: Instant::now() - Duration::from_secs(10),
            art_key: None,
            art_drawn: None,
            idle_done: false,
            message: String::new(),
            audio: AudioMonitor::off(),
            media_key: String::new(),
            fullscreen_paused: false,
            ytdlp,
            held_pts: None,
            youtube: None,
            fitted: None,
            download: None,
            download_failed: None,
            downloaded: Vec::new(),
            decoder_start: Duration::ZERO,
            play_audio: false,
            soundtrack: None,
            soundtrack_for: None,
            loop_playback: true,
            browser_hold: false,
            held_download: false,
            held_mpris: Vec::new(),
            held_mpv: None,
            resume_at: None,
        })
    }

    fn reload(&mut self) {
        let Some(path) = &self.config_path else {
            self.message = "no config file to reload".into();
            return;
        };
        match crate::load(Some(path)) {
            Ok((config, _)) => {
                if let Err(err) = self.renderer.set_settings(config.asciilarp.clone()) {
                    self.message = format!("reload rejected asciiLarp settings: {err}");
                    return;
                }
                let backend_changed = config.display.backend != self.config.display.backend;
                self.config = config;
                self.message = if backend_changed {
                    "reloaded config; restart to change the display backend".into()
                } else {
                    "reloaded config".into()
                };
                self.idle_done = false;
                eprintln!("mwp: {}", self.message);
            }
            Err(err) => {
                self.message = format!("reload failed: {err}");
                eprintln!("mwp: {}", self.message);
            }
        }
    }

    fn timeout(&self) -> Duration {
        let poll = self.config.poll_interval();
        if self.fullscreen_paused
            || self.active.as_ref().map(|a| a.playback) == Some(Playback::Paused)
        {
            return poll;
        }
        if self.effective() == EffectiveMode::Video && self.decoder.is_some() {
            let now = Instant::now();
            if self.clock.frames_to_drop(now) > 0 {
                return Duration::from_millis(20);
            }
            let deadline = self.clock.deadline();
            if deadline <= now {
                return Duration::from_millis(5);
            }
            return (deadline - now).min(poll);
        }
        if self.effective() == EffectiveMode::Music && self.config.audio.reactive {
            let deadline = self.clock.deadline();
            let now = Instant::now();
            if deadline > now {
                return (deadline - now).min(poll);
            }
            return Duration::from_millis(5);
        }
        poll
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let now = Instant::now();
        if now.saturating_duration_since(self.last_poll) >= self.config.poll_interval() {
            self.refresh_media(now);
            self.last_poll = now;
        }
        if self.config.display.pause_on_fullscreen && self.backend.fullscreen().unwrap_or(false) {
            if !self.fullscreen_paused {
                self.held_pts = self
                    .pending
                    .as_ref()
                    .map(|frame| frame.pts_us)
                    .or_else(|| self.decoder.as_ref().map(|decoder| decoder.next_pts_us()));
                self.decoder = None;
                self.decoder_key = None;
                self.pending = None;
                self.fullscreen_paused = true;
                self.message = "paused while a window is fullscreen".into();
            }
            return Ok(());
        }
        if self.fullscreen_paused {
            self.fullscreen_paused = false;
            self.clock.reset(Instant::now());
            self.message.clear();
        }
        match self.effective() {
            EffectiveMode::Video => self.drive_video()?,
            EffectiveMode::Music => self.drive_music()?,
            EffectiveMode::Idle => self.drive_idle()?,
        }
        Ok(())
    }

    fn effective(&self) -> EffectiveMode {
        let (frames, art) = match &self.active {
            Some(active) if active.playback != Playback::Stopped => (
                frames_available(&active.frames, self.ytdlp),
                active.artwork.is_some() || matches!(active.kind, MediaKind::Audio),
            ),
            _ => (false, false),
        };
        // Audio with no artwork still has nothing to draw in music mode.
        let art = art
            && self
                .active
                .as_ref()
                .and_then(|a| a.artwork.as_ref())
                .is_some();
        mwp_core::resolve_mode(self.mode, frames, art)
    }

    fn refresh_media(&mut self, now: Instant) {
        let mut candidates = Candidates::default();
        if let Some(path) = &self.explicit {
            let text = path.to_string_lossy().into_owned();
            if text.starts_with("http://") || text.starts_with("https://") {
                candidates.explicit = Some(ExplicitPlay {
                    path: text,
                    probe: None,
                });
            } else {
                match probe_path(path) {
                    Ok(probe) => {
                        candidates.explicit = Some(ExplicitPlay {
                            path: text,
                            probe: Some(probe),
                        });
                    }
                    Err(err) => self.message = format!("cannot read {text}: {err}"),
                }
            }
        }
        if let Some(socket) = self.mpv_socket() {
            if let Ok(Some(snap)) = poll_mpv(&socket) {
                let kind = if snap.video_format.is_some() {
                    MediaKind::Video
                } else {
                    MediaKind::Audio
                };
                let frames = if kind == MediaKind::Video {
                    classify_location(&snap.path, &snap.path)
                } else {
                    FrameSource::None
                };
                candidates.mpv = Some(PlayerSnapshot {
                    source: RankSource::Mpv,
                    player: "mpv".into(),
                    title: snap.title,
                    playback: if snap.paused {
                        Playback::Paused
                    } else {
                        Playback::Playing
                    },
                    kind,
                    frames,
                    artwork: None,
                    position: snap.position,
                    rate: snap.speed,
                    video_size: None,
                });
            }
        }
        if let Ok(snapshot) = poll_mpris() {
            candidates.mpris = snapshot.players;
        }
        if let Some((update, at)) = &self.browser {
            let stale = Duration::from_millis(self.config.media.browser_stale_ms);
            if browser_is_fresh(now.saturating_duration_since(*at), stale) {
                let size = if update.video_width > 0 && update.video_height > 0 {
                    Some((update.video_width, update.video_height))
                } else {
                    None
                };
                candidates.browser = browser_player(
                    &update.kind,
                    &update.title,
                    &update.page_url,
                    &update.current_src,
                    update.paused,
                    Some(Duration::from_millis(update.current_time_ms)),
                    &update.poster,
                    size,
                );
            }
        }
        let chosen: Option<Chosen> = choose(&candidates);
        let Some(chosen) = chosen else {
            if self.active.is_some() {
                self.active = None;
                self.decoder = None;
                self.decoder_key = None;
                self.pending = None;
                self.idle_done = false;
            }
            return;
        };
        let mut next = Active::from_player(chosen.player, now);
        if let Some(previous) = &self.active {
            if previous.key() == next.key() {
                next.position = previous.position;
                next.observed_at = previous.observed_at;
                let rate = next.rate;
                let playback = next.playback;
                let reported = chosen_position(&candidates, &next);
                next.note_timing(reported, now, rate, playback);
            }
        }
        if next.key() != self.media_key {
            self.renderer.reset();
            self.media_key = next.key();
            self.art_key = None;
            self.art_drawn = None;
            self.idle_done = false;
            self.decoder = None;
            self.decoder_key = None;
            self.pending = None;
            self.clock.reset(now);
            self.held_pts = None;
        }
        self.active = Some(next);
    }

    fn drive_video(&mut self) -> anyhow::Result<()> {
        self.idle_done = false;
        let Some((frames, playback, title, video_size, source, estimated)) =
            self.active.as_ref().map(|active| {
                (
                    active.frames.clone(),
                    active.playback,
                    active.title.clone(),
                    active.video_size,
                    active.source,
                    active.estimated(Instant::now()),
                )
            })
        else {
            return Ok(());
        };
        if playback == Playback::Paused {
            self.stop_soundtrack();
            self.message = format!("paused: {title}");
            return Ok(());
        }
        let path = match self.prepare_remote(&frames, &title)? {
            RemotePrep::Paused => {
                self.stop_soundtrack();
                return Ok(());
            }
            RemotePrep::Path(path) => path,
        };
        let (src_w, src_h) = video_size.unwrap_or((640, 360));
        let external = !matches!(source, RankSource::Explicit);
        let starting = self.decoder.is_none();
        let start = if starting {
            if let Some(at) = self.resume_at.take() {
                at
            } else if external {
                estimated
            } else {
                Duration::from_micros(self.held_pts.unwrap_or(0))
            }
        } else {
            Duration::from_micros(self.held_pts.unwrap_or(0))
        };
        self.fit_grid_to_screen();
        self.ensure_decoder(&path, start, src_w, src_h)?;
        if self.play_audio && !external {
            self.message = format!("video: {title} (audio)");
            self.sync_soundtrack(&path);
        } else {
            self.stop_soundtrack();
            self.message = format!("video: {title}");
        }
        if external {
            self.seek_if_player_jumped(&path, estimated, src_w, src_h)?;
        }
        self.pace_local()?;
        Ok(())
    }

    fn sync_soundtrack(&mut self, path: &str) {
        if path.starts_with("http://") || path.starts_with("https://") {
            self.stop_soundtrack();
            return;
        }
        if self.soundtrack_for.as_deref() == Some(path) {
            return;
        }
        match Soundtrack::open(Path::new(path), self.decoder_start) {
            Ok(track) => {
                self.soundtrack = Some(track);
                self.soundtrack_for = Some(path.to_string());
            }
            Err(err) => {
                self.soundtrack = None;
                self.soundtrack_for = Some(path.to_string());
                self.message = format!("audio: {err}");
            }
        }
    }

    fn stop_soundtrack(&mut self) {
        self.soundtrack = None;
        self.soundtrack_for = None;
    }

    fn fit_grid_to_screen(&mut self) {
        let Some((width, height)) = self.backend.canvas_size() else {
            return;
        };
        if width < 64 || height < 64 || self.fitted == Some((width, height)) {
            return;
        }
        let block = self.renderer.settings().block_width;
        let current = self.renderer.settings().columns;
        let columns = asciilarp::display_columns(width, block, self.config.asciilarp.columns);
        if columns != current {
            let mut next = self.renderer.settings().clone();
            next.columns = columns;
            if self.renderer.set_settings(next).is_err() {
                return;
            }
            self.art_key = None;
        }
        self.fitted = Some((width, height));
    }

    fn seek_if_player_jumped(
        &mut self,
        path: &str,
        target: Duration,
        src_w: u32,
        src_h: u32,
    ) -> anyhow::Result<()> {
        let Some(presented) = self.held_pts else {
            return Ok(());
        };
        if !player_jumped(presented, target.as_micros() as u64) {
            return Ok(());
        }
        if self.last_seek.elapsed() < Duration::from_secs(3) {
            return Ok(());
        }
        self.decoder = None;
        self.decoder_key = None;
        self.pending = None;
        self.held_pts = None;
        self.ensure_decoder(path, target, src_w, src_h)
    }

    fn prepare_remote(&mut self, frames: &FrameSource, title: &str) -> anyhow::Result<RemotePrep> {
        let remote = match frames {
            FrameSource::YouTube(url) | FrameSource::Http(url) => Some(url.clone()),
            FrameSource::File(path) => return Ok(RemotePrep::Path(path.clone())),
            FrameSource::Unavailable(reason) => {
                self.message = reason.clone();
                return Ok(RemotePrep::Paused);
            }
            FrameSource::None => return Ok(RemotePrep::Paused),
        };
        let Some(url) = remote else {
            return Ok(RemotePrep::Paused);
        };
        if let Some((_, path)) = self.downloaded.iter().find(|(page, _)| page == &url) {
            return Ok(RemotePrep::Path(path.display().to_string()));
        }
        if self.download_failed.as_deref() == Some(url.as_str()) {
            return match self.resolve_frames(frames)? {
                Some(path) => Ok(RemotePrep::Path(path)),
                None => Ok(RemotePrep::Paused),
            };
        }
        if !self.ytdlp {
            self.message = "yt-dlp is not installed; streaming instead".into();
            return match self.resolve_frames(frames)? {
                Some(path) => Ok(RemotePrep::Path(path)),
                None => Ok(RemotePrep::Paused),
            };
        }
        if self.download.as_ref().map(VideoDownload::url) != Some(url.as_str()) {
            let output = download_path(&paths::runtime_dir().join("downloads"), &url);
            match VideoDownload::spawn(self.ytdlp_bin().as_path(), &url, &output) {
                Ok(job) => self.download = Some(job),
                Err(err) => {
                    self.download_failed = Some(url);
                    self.message = format!("yt-dlp: {err}");
                    return match self.resolve_frames(frames)? {
                        Some(path) => Ok(RemotePrep::Path(path)),
                        None => Ok(RemotePrep::Paused),
                    };
                }
            }
        }
        let poll = self
            .download
            .as_mut()
            .map(VideoDownload::poll)
            .unwrap_or(DownloadPoll::Failed("download missing".into()));
        match poll {
            DownloadPoll::Running => {
                self.hold_players_for_download();
                self.message =
                    format!("downloading {title} with yt-dlp (paused until it finishes)");
                Ok(RemotePrep::Paused)
            }
            DownloadPoll::Ready(path) => {
                self.release_held_players();
                self.download = None;
                self.downloaded.push((url, path.clone()));
                self.explicit = Some(path.clone());
                self.youtube = None;
                self.decoder = None;
                self.decoder_key = None;
                self.pending = None;
                self.held_pts = None;
                self.message = "download finished, playing".into();
                Ok(RemotePrep::Path(path.display().to_string()))
            }
            DownloadPoll::Failed(err) => {
                self.release_held_players();
                self.download = None;
                self.download_failed = Some(url);
                self.message = format!("yt-dlp download failed ({err}); streaming");
                match self.resolve_frames(frames)? {
                    Some(path) => Ok(RemotePrep::Path(path)),
                    None => Ok(RemotePrep::Paused),
                }
            }
        }
    }

    fn hold_players_for_download(&mut self) {
        if self.held_download {
            return;
        }
        self.resume_at = self
            .active
            .as_ref()
            .map(|active| active.estimated(Instant::now()));
        self.held_mpris = pause_playing();
        if let Some(socket) = self.mpv_socket() {
            if set_paused(&socket, true).is_ok() {
                self.held_mpv = Some(socket);
            }
        }
        self.browser_hold = true;
        self.held_download = true;
    }

    fn release_held_players(&mut self) {
        if !self.held_download {
            return;
        }
        let names = std::mem::take(&mut self.held_mpris);
        resume_players(&names);
        if let Some(socket) = self.held_mpv.take() {
            let _ = set_paused(&socket, false);
        }
        self.browser_hold = false;
        self.held_download = false;
    }

    fn ytdlp_bin(&self) -> PathBuf {
        if self.config.media.yt_dlp.is_empty() {
            PathBuf::from("yt-dlp")
        } else {
            PathBuf::from(&self.config.media.yt_dlp)
        }
    }

    fn resolve_frames(&mut self, source: &FrameSource) -> anyhow::Result<Option<String>> {
        match source {
            FrameSource::File(path) => Ok(Some(path.clone())),
            FrameSource::Http(url) => Ok(Some(url.clone())),
            FrameSource::YouTube(page) => {
                if let Some((cached, url)) = &self.youtube {
                    if cached == page {
                        return Ok(Some(url.clone()));
                    }
                }
                if !self.ytdlp {
                    self.message = "YouTube frames need yt-dlp on PATH".into();
                    return Ok(None);
                }
                let binary = if self.config.media.yt_dlp.is_empty() {
                    PathBuf::from("yt-dlp")
                } else {
                    PathBuf::from(&self.config.media.yt_dlp)
                };
                match resolve_youtube(&binary, page) {
                    Ok(url) => {
                        self.youtube = Some((page.clone(), url.clone()));
                        Ok(Some(url))
                    }
                    Err(err) => {
                        self.message = format!("yt-dlp: {err}");
                        Ok(None)
                    }
                }
            }
            FrameSource::Unavailable(reason) => {
                self.message = reason.clone();
                Ok(None)
            }
            FrameSource::None => Ok(None),
        }
    }

    fn ensure_decoder(
        &mut self,
        path: &str,
        start: Duration,
        src_w: u32,
        src_h: u32,
    ) -> anyhow::Result<()> {
        if self.decoder.is_some() && self.decoder_key.as_deref() == Some(path) {
            return Ok(());
        }
        let probed = if path.starts_with("http://") || path.starts_with("https://") {
            None
        } else {
            probe_path(Path::new(path)).ok()
        };
        let (w, h) = match probed {
            Some(Probe::Video { width, height, .. }) => {
                decode_dimensions(width, height, self.renderer.settings())?
            }
            _ => decode_dimensions(src_w, src_h, self.renderer.settings())?,
        };
        let opened = if start > Duration::from_millis(400) {
            DecoderHandle::spawn_fast(Path::new(path), start, w, h)
        } else {
            DecoderHandle::spawn(Path::new(path), start, w, h)
        };
        match opened {
            Ok(handle) => {
                self.decoder = Some(handle);
                self.decoder_key = Some(path.to_string());
                self.decoder_start = start;
                self.soundtrack_for = None;
                self.pending = None;
                self.clock.reset(Instant::now());
                self.last_seek = Instant::now();
                self.held_pts = None;
                Ok(())
            }
            Err(err) => {
                self.message = format!("ffmpeg: {err}");
                Ok(())
            }
        }
    }

    fn pace_local(&mut self) -> anyhow::Result<()> {
        if self.presented == 0 {
            // ffmpeg's startup is not part of the animation clock. Starting
            // here keeps the opening frames instead of dropping them.
            self.clock.reset(Instant::now());
        }
        let now = Instant::now();
        while self.clock.frames_to_drop(now) > 0 {
            if self.take_frame().is_some() {
                self.clock.advance();
                self.dropped += 1;
            } else {
                break;
            }
        }
        if Instant::now() + Duration::from_millis(2) < self.clock.deadline()
            && self.clock.index() > 0
        {
            return Ok(());
        }
        if let Some(frame) = self.take_frame() {
            self.held_pts = Some(frame.pts_us.saturating_add(asciilarp::frame_pts_us(1)));
            self.push_frame(&frame)?;
            self.clock.advance();
        }
        Ok(())
    }

    fn take_frame(&mut self) -> Option<RawFrame> {
        if let Some(frame) = self.pending.take() {
            return Some(frame);
        }
        let decoder = self.decoder.as_mut()?;
        match decoder.try_recv() {
            Some(DecoderMsg::Frame(frame)) => Some(frame),
            Some(DecoderMsg::Ended) => {
                self.decoder = None;
                self.decoder_key = None;
                self.pending = None;
                self.held_pts = None;
                self.soundtrack = None;
                self.soundtrack_for = None;
                if self.loop_playback && self.explicit.is_some() {
                    self.message = "looping".into();
                    return None;
                }
                if self.active.as_ref().map(|a| a.source) == Some(RankSource::Explicit) {
                    self.explicit = None;
                    self.active = None;
                    self.idle_done = false;
                    self.message = "playback ended".into();
                }
                None
            }
            Some(DecoderMsg::Error(err)) => {
                self.message = format!("ffmpeg: {err}");
                self.decoder = None;
                self.decoder_key = None;
                None
            }
            None => None,
        }
    }

    fn push_frame(&mut self, frame: &RawFrame) -> anyhow::Result<()> {
        let view = Frame::new(frame.width, frame.height, &frame.rgb)?;
        self.renderer.push(view)?;
        let raster = self.renderer.raster()?;
        self.backend.present(&raster)?;
        self.presented += 1;
        Ok(())
    }

    fn drive_music(&mut self) -> anyhow::Result<()> {
        self.decoder = None;
        self.decoder_key = None;
        self.pending = None;
        let Some(artwork) = self
            .active
            .as_ref()
            .and_then(|active| active.artwork.clone())
        else {
            self.message = "music mode: no artwork".into();
            return Ok(());
        };
        let title = self
            .active
            .as_ref()
            .map(|a| a.title.clone())
            .unwrap_or_default();
        self.fit_grid_to_screen();
        if self.art_key.as_deref() != Some(artwork.as_str()) {
            match load_artwork(&artwork) {
                Ok(image) => {
                    self.renderer.reset();
                    let view = Frame::new(image.width, image.height, &image.rgb)?;
                    self.renderer.push(view)?;
                    self.art_key = Some(artwork.clone());
                }
                Err(err) => {
                    self.message = format!("artwork: {err}");
                    return Ok(());
                }
            }
        }
        if self.config.audio.reactive {
            if matches!(self.audio.state(), AudioState::Off) {
                self.audio = AudioMonitor::start();
            }
        } else if !matches!(self.audio.state(), AudioState::Off) {
            self.audio = AudioMonitor::off();
        }
        let reactive =
            self.config.audio.reactive && matches!(self.audio.state(), AudioState::Active);
        let gain = if reactive {
            asciilarp::reactive_gain(self.audio.rms())
        } else {
            1.0
        };
        let now = Instant::now();
        let fresh = self.art_drawn.as_deref() != Some(artwork.as_str());
        if fresh || (reactive && now >= self.clock.deadline()) {
            let raster = self.renderer.raster_with_gain(gain)?;
            self.backend.present(&raster)?;
            self.presented += 1;
            self.art_drawn = Some(artwork);
            if reactive {
                self.clock.advance();
                if self.clock.frames_to_drop(Instant::now()) > 2 {
                    self.clock.reset(Instant::now());
                }
            }
        }
        self.message = format!("music: {title}");
        Ok(())
    }

    fn drive_idle(&mut self) -> anyhow::Result<()> {
        self.decoder = None;
        self.decoder_key = None;
        self.pending = None;
        self.stop_soundtrack();
        if !matches!(self.audio.state(), AudioState::Off) {
            self.audio = AudioMonitor::off();
        }
        if self.idle_done {
            return Ok(());
        }
        self.apply_idle()?;
        self.idle_done = true;
        if self.message.is_empty() {
            self.message = "idle".into();
        }
        Ok(())
    }

    fn apply_idle(&mut self) -> anyhow::Result<()> {
        if !self.config.idle.restore_command.trim().is_empty() {
            self.backend.hide()?;
            let command = self.config.idle.restore_command.clone();
            let status = Command::new("sh").arg("-c").arg(&command).status();
            match status {
                Ok(status) if status.success() => {
                    self.message = "idle: restore command finished".into();
                }
                Ok(status) => self.message = format!("idle restore command exited {status}"),
                Err(err) => self.message = format!("idle restore command failed: {err}"),
            }
            return Ok(());
        }
        let wallpaper = self.config.idle.wallpaper.trim().to_string();
        if wallpaper.is_empty() {
            self.message = "idle wallpaper is not configured".into();
            return Ok(());
        }
        let image = load_artwork(&wallpaper)?;
        let mut raster = Raster {
            width: image.width,
            height: image.height,
            rgb: image.rgb,
        };
        if let Some((canvas_w, canvas_h)) = self.backend.canvas_size() {
            let background = self.config.asciilarp.background_rgb()?;
            raster = match self.config.idle.wallpaper_fit {
                mwp_core::WallpaperFit::Fill => cover_crop(&raster, canvas_w, canvas_h)?,
                mwp_core::WallpaperFit::Center
                    if raster.width <= canvas_w && raster.height <= canvas_h =>
                {
                    place_on_canvas(&raster, canvas_w, canvas_h, background)?
                }
                mwp_core::WallpaperFit::Fit | mwp_core::WallpaperFit::Center => raster,
            };
        }
        self.backend.present(&raster)?;
        self.message = "idle".into();
        Ok(())
    }

    fn shutdown(&mut self) {
        self.decoder = None;
        self.stop_soundtrack();
        let _ = self.apply_idle();
    }

    fn mpv_socket(&self) -> Option<PathBuf> {
        if !self.config.media.mpv_socket.is_empty() {
            let path = PathBuf::from(&self.config.media.mpv_socket);
            return path.exists().then_some(path);
        }
        let mut candidates = Vec::new();
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            candidates.push(PathBuf::from(&runtime).join("mpv/socket"));
            candidates.push(PathBuf::from(&runtime).join("mpv.sock"));
        }
        candidates.push(PathBuf::from("/tmp/mpv-socket"));
        candidates.into_iter().find(|path| path.exists())
    }

    fn status(&self) -> Status {
        let (player, title, kind, frames) = match &self.active {
            Some(active) => (
                active.player.clone(),
                active.title.clone(),
                active.kind.as_str().to_string(),
                format!("{:?}", active.frames),
            ),
            None => (String::new(), String::new(), "none".into(), String::new()),
        };
        Status {
            running: true,
            pid: std::process::id(),
            mode: self.mode.as_str().to_string(),
            effective: self.effective().as_str().to_string(),
            backend: self.backend.name().to_string(),
            media_player: player,
            media_title: title,
            media_kind: kind,
            frame_source: frames,
            frames_presented: self.presented,
            frames_dropped: self.dropped,
            fps: FPS,
            monitors: self.backend.monitor_count() as u32,
            fullscreen_paused: self.fullscreen_paused,
            audio_reactive: self.audio.label(),
            message: self.message.clone(),
        }
    }

    fn handle(&mut self, request: Request, stop: &AtomicBool, reload: &AtomicBool) -> Response {
        match request {
            Request::Status => Response {
                ok: true,
                error: String::new(),
                status: Some(self.status()),
                browser_hold: self.browser_hold,
            },
            Request::Stop => {
                stop.store(true, Ordering::Relaxed);
                Response {
                    ok: true,
                    error: String::new(),
                    status: Some(self.status()),
                    browser_hold: self.browser_hold,
                }
            }
            Request::Reload => {
                reload.store(true, Ordering::Relaxed);
                Response {
                    ok: true,
                    error: String::new(),
                    status: Some(self.status()),
                    browser_hold: self.browser_hold,
                }
            }
            Request::SetMode { mode } => {
                self.mode = mode;
                self.idle_done = false;
                self.renderer.reset();
                self.message = format!("mode set to {mode}");
                Response {
                    ok: true,
                    error: String::new(),
                    status: Some(self.status()),
                    browser_hold: self.browser_hold,
                }
            }
            Request::Play {
                path,
                audio,
                loop_playback,
            } => {
                let remote = path.starts_with("http://") || path.starts_with("https://");
                self.play_audio = audio;
                self.loop_playback = loop_playback;
                if !audio {
                    self.stop_soundtrack();
                }
                self.explicit = Some(PathBuf::from(&path));
                self.youtube = None;
                self.download = None;
                self.download_failed = None;
                self.mode = Mode::Auto;
                self.decoder = None;
                self.decoder_key = None;
                self.pending = None;
                self.idle_done = false;
                self.media_key.clear();
                self.last_poll = Instant::now() - Duration::from_secs(10);
                self.message = if remote {
                    "resolving the page with yt-dlp".into()
                } else {
                    "playing a local file".into()
                };
                Response {
                    ok: true,
                    error: String::new(),
                    status: Some(self.status()),
                    browser_hold: self.browser_hold,
                }
            }
            Request::BrowserUpdate { payload } => {
                self.browser = Some((payload, Instant::now()));
                self.last_poll = Instant::now() - Duration::from_secs(10);
                Response {
                    ok: true,
                    error: String::new(),
                    status: Some(self.status()),
                    browser_hold: self.browser_hold,
                }
            }
        }
    }
}

enum RemotePrep {
    Paused,
    Path(String),
}

fn frames_available(source: &FrameSource, ytdlp: bool) -> bool {
    match source {
        FrameSource::File(_) | FrameSource::Http(_) => true,
        FrameSource::YouTube(_) => ytdlp,
        FrameSource::None | FrameSource::Unavailable(_) => false,
    }
}

fn chosen_position(candidates: &Candidates, active: &Active) -> Option<Duration> {
    let players = candidates
        .mpris
        .iter()
        .chain(candidates.mpv.iter())
        .chain(candidates.browser.iter());
    for player in players {
        if player.player == active.player && player.title == active.title {
            return player.position;
        }
    }
    if active.source == RankSource::Explicit {
        return None;
    }
    None
}

fn map_backend(kind: mwp_core::BackendKind) -> BackendKind {
    match kind {
        mwp_core::BackendKind::Auto => BackendKind::Auto,
        mwp_core::BackendKind::Wayland => BackendKind::Wayland,
        mwp_core::BackendKind::X11 => BackendKind::X11,
        mwp_core::BackendKind::Headless => BackendKind::Headless,
    }
}

fn bind_listener() -> anyhow::Result<UnixListener> {
    let path = paths::socket_path();
    if let Some(pid) = read_pid() {
        if pid_alive(pid) {
            return Err(anyhow!("daemon already running with pid {pid}"));
        }
    }
    let _ = std::fs::remove_file(&path);
    let listener =
        UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn write_pid() -> anyhow::Result<()> {
    std::fs::write(paths::pid_path(), format!("{}\n", std::process::id()))?;
    Ok(())
}

fn accept_clients(
    listener: &UnixListener,
    engine: &mut Engine,
    stop: &AtomicBool,
    reload: &AtomicBool,
) {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                // A nonblocking listener accepts nonblocking sockets. The
                // request read then returns EAGAIN and the client sees
                // "resource temporarily unavailable" with no reply.
                let _ = stream.set_nonblocking(false);
                let _ = handle_client(stream, engine, stop, reload);
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => break,
        }
    }
}

fn handle_client(
    stream: UnixStream,
    engine: &mut Engine,
    stop: &AtomicBool,
    reload: &AtomicBool,
) -> anyhow::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(1))).ok();
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let request = mwp_core::decode_request(&line).unwrap_or(Request::Status);
    let response = engine.handle(request, stop, reload);
    let mut stream = reader.into_inner();
    let body = mwp_core::encode_response(&response)?;
    stream.write_all(format!("{body}\n").as_bytes())?;
    Ok(())
}

fn poll_wait(fds: &mut [libc::pollfd], timeout: Duration) -> anyhow::Result<()> {
    let ms = timeout.as_millis().min(i32::MAX as u128) as libc::c_int;
    loop {
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.into());
        }
        return Ok(());
    }
}

fn sd_notify_ready() {
    let Ok(raw) = std::env::var("NOTIFY_SOCKET") else {
        return;
    };
    if raw.is_empty() {
        return;
    }
    let socket = match UnixDatagram::unbound() {
        Ok(socket) => socket,
        Err(_) => return,
    };
    let addr = if let Some(name) = raw.strip_prefix('@') {
        SocketAddr::from_abstract_name(name).ok()
    } else {
        SocketAddr::from_pathname(Path::new(&raw)).ok()
    };
    if let Some(addr) = addr {
        let _ = socket.send_to_addr(b"READY=1\n", &addr);
    }
}
