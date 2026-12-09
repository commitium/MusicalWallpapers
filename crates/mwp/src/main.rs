use std::path::PathBuf;
use std::process::ExitCode;

use asciilarp::Settings;
use clap::{Parser, Subcommand, ValueEnum};
use mwp::client::{exchange, status};
use mwp::daemon::{self, serve};
use mwp::doctor;
use mwp::render::{render_file, RenderRequest};
use mwp_core::{Mode, Request};

#[derive(Parser)]
#[command(
    name = "mwp",
    version,
    about = "MusicalWallpapers — dynamic wallpapers rendered with asciiLarp"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon. Without --foreground, it detaches into its own session.
    Start {
        #[arg(long)]
        foreground: bool,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Ask the daemon to exit.
    Stop,
    /// Stop the daemon if it is running, then start it again.
    Restart {
        #[arg(long)]
        foreground: bool,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Print what the daemon is drawing.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Re-read the config file.
    Reload,
    /// Force auto, video, music, or static until the daemon restarts.
    Mode { mode: ModeArg },
    /// Check ffmpeg, the session bus, and which display backend would be used.
    Doctor {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Decode a local file to asciiLarp PNG frames. No display, no audio.
    Render {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long, default_value_t = 16)]
        frames: u32,
        #[arg(long)]
        columns: Option<u32>,
        #[arg(long)]
        block_width: Option<u32>,
        #[arg(long)]
        block_height: Option<u32>,
        #[arg(long)]
        temporal_threshold: Option<u8>,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Play a local file, or a YouTube / direct media URL.
    Play {
        target: String,
        /// Play the file's audio track. Off unless you pass this flag.
        #[arg(long)]
        audio: bool,
        /// Loop the file. On by default. Pass --no-loop to play once.
        #[arg(long = "loop", default_value_t = true, action = clap::ArgAction::SetTrue, overrides_with = "no_loop")]
        loop_playback: bool,
        #[arg(long, action = clap::ArgAction::SetTrue, overrides_with = "loop_playback")]
        no_loop: bool,
    },
    /// Chrome/Firefox native messaging host. Forwards metadata to the daemon.
    BrowserHost,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    Auto,
    Video,
    Music,
    Static,
}

impl From<ModeArg> for Mode {
    fn from(mode: ModeArg) -> Self {
        match mode {
            ModeArg::Auto => Mode::Auto,
            ModeArg::Video => Mode::Video,
            ModeArg::Music => Mode::Music,
            ModeArg::Static => Mode::Static,
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("mwp: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let cli = Cli::parse();
    match cli.command {
        Command::Start { foreground, config } => {
            if foreground {
                serve(config.as_deref())?;
            } else {
                daemon::spawn_background(config)?;
                println!("MusicalWallpapers daemon started");
            }
        }
        Command::Stop => daemon::stop_daemon(false)?,
        Command::Restart { foreground, config } => {
            daemon::stop_daemon(true)?;
            if foreground {
                serve(config.as_deref())?;
            } else {
                daemon::spawn_background(config)?;
                println!("MusicalWallpapers daemon restarted");
            }
        }
        Command::Status { json } => {
            let snapshot = status();
            if json {
                println!("{}", serde_json::to_string_pretty(&snapshot)?);
            } else if snapshot.running {
                println!("MusicalWallpapers is running (pid {})", snapshot.pid);
                println!("mode {} -> {}", snapshot.mode, snapshot.effective);
                println!(
                    "backend {} on {} monitor(s)",
                    snapshot.backend, snapshot.monitors
                );
                if !snapshot.media_title.is_empty() {
                    println!(
                        "media {} [{}] via {}",
                        snapshot.media_title, snapshot.media_kind, snapshot.media_player
                    );
                }
                println!(
                    "frames presented {} dropped {} at {} FPS",
                    snapshot.frames_presented, snapshot.frames_dropped, snapshot.fps
                );
                if snapshot.fullscreen_paused {
                    println!("rendering is paused for a fullscreen window");
                }
                println!("audio-reactive: {}", snapshot.audio_reactive);
                if !snapshot.message.is_empty() {
                    println!("{}", snapshot.message);
                }
            } else {
                println!("MusicalWallpapers is not running");
                return Ok(ExitCode::from(1));
            }
            if !snapshot.running {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Reload => {
            let response = exchange(&Request::Reload)?;
            if !response.ok {
                return Err(anyhow::anyhow!(response.error));
            }
            println!("reloaded");
        }
        Command::Mode { mode } => {
            let response = exchange(&Request::SetMode { mode: mode.into() })?;
            if !response.ok {
                return Err(anyhow::anyhow!(response.error));
            }
            println!("mode set to {}", Mode::from(mode));
        }
        Command::Doctor { config } => {
            let report = doctor::doctor(config.as_deref());
            doctor::print(&report);
            if report.fatal {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Render {
            input,
            output,
            frames,
            columns,
            block_width,
            block_height,
            temporal_threshold,
            config,
        } => {
            let (loaded, _) = mwp::load(config.as_deref())?;
            let mut settings = loaded.asciilarp;
            apply_overrides(
                &mut settings,
                columns,
                block_width,
                block_height,
                temporal_threshold,
            );
            let count = render_file(RenderRequest {
                input: &input,
                output: &output,
                frames,
                settings,
            })?;
            println!("wrote {count} asciiLarp frame(s) to {}", output.display());
        }
        Command::Play {
            target,
            audio,
            loop_playback,
            no_loop,
        } => {
            let target = play_target(&target)?;
            let response = exchange(&Request::Play {
                path: target.clone(),
                audio,
                loop_playback: loop_playback && !no_loop,
            })?;
            if !response.ok {
                return Err(anyhow::anyhow!(response.error));
            }
            if audio {
                println!("playing {target} with audio");
            } else {
                println!("playing {target}");
            }
        }
        Command::BrowserHost => mwp::browser_host::run()?,
    }
    Ok(ExitCode::SUCCESS)
}

fn play_target(raw: &str) -> anyhow::Result<String> {
    let target = raw.trim();
    if target.starts_with("http://") || target.starts_with("https://") {
        return Ok(target.to_string());
    }
    let path = PathBuf::from(target);
    if !path.is_file() {
        return Err(anyhow::anyhow!(
            "{target} is not a file. To wallpaper the YouTube tab, pass its page URL, for example mwp play 'https://www.youtube.com/watch?v=…'"
        ));
    }
    Ok(path.canonicalize()?.display().to_string())
}

fn apply_overrides(
    settings: &mut Settings,
    columns: Option<u32>,
    block_width: Option<u32>,
    block_height: Option<u32>,
    temporal_threshold: Option<u8>,
) {
    if let Some(columns) = columns {
        settings.columns = columns;
    }
    if let Some(block_width) = block_width {
        settings.block_width = block_width;
    }
    if let Some(block_height) = block_height {
        settings.block_height = block_height;
    }
    if let Some(temporal_threshold) = temporal_threshold {
        settings.temporal_threshold = temporal_threshold;
    }
}
