//! `mwp doctor` reports what this machine can actually run.
//!
//! It does not start a wallpaper surface and it does not contact the network.

use std::path::Path;
use std::process::Command;

use mwp_core::BackendKind;

use crate::paths::{self, pid_alive, read_pid};
use crate::which;

pub struct Report {
    pub lines: Vec<String>,
    pub fatal: bool,
}

pub fn doctor(config_path: Option<&Path>) -> Report {
    let mut lines = Vec::new();
    let mut fatal = false;
    lines.push(format!("MusicalWallpapers {}", env!("CARGO_PKG_VERSION")));

    match which("ffmpeg") {
        Some(path) => lines.push(format!("[ok]   ffmpeg: {}", path.display())),
        None => {
            lines.push("[fail] ffmpeg is not on PATH. Video mode needs it.".into());
            fatal = true;
        }
    }
    match which("ffprobe") {
        Some(path) => lines.push(format!("[ok]   ffprobe: {}", path.display())),
        None => {
            lines.push("[fail] ffprobe is not on PATH. Media classification needs it.".into());
            fatal = true;
        }
    }

    match crate::load(config_path) {
        Ok((config, stored)) => {
            let where_ = stored
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "built-in defaults".into());
            lines.push(format!("[ok]   config: {where_}"));
            lines.push(format!(
                "[ok]   asciiLarp: {} FPS, {} columns, block {}x{}, temporal threshold {}",
                asciilarp::FPS,
                config.asciilarp.columns,
                config.asciilarp.block_width,
                config.asciilarp.block_height,
                config.asciilarp.temporal_threshold
            ));
            match config.display.backend {
                BackendKind::Auto => lines.push(
                    "[info] display backend auto: Wayland when WAYLAND_DISPLAY is set, otherwise X11"
                        .into(),
                ),
                other => lines.push(format!("[info] display backend is set to {other:?}")),
            }
            if config.audio.reactive {
                match which("pw-cat").or_else(|| which("pw-record")) {
                    Some(path) => lines.push(format!(
                        "[ok]   audio-reactive: {} (PipeWire monitor, not playback)",
                        path.display()
                    )),
                    None => {
                        lines.push("[warn] audio.reactive is true but pw-cat was not found".into())
                    }
                }
            } else {
                lines.push("[info] audio-reactive is off".into());
            }
            if config.idle.wallpaper.is_empty() && config.idle.restore_command.is_empty() {
                lines.push("[warn] idle wallpaper and restore_command are both empty".into());
            }
        }
        Err(err) => {
            lines.push(format!("[fail] config: {err}"));
            fatal = true;
        }
    }

    match std::env::var("WAYLAND_DISPLAY") {
        Ok(value) if !value.is_empty() => lines.push(format!("[ok]   WAYLAND_DISPLAY={value}")),
        _ => lines.push("[info] WAYLAND_DISPLAY is unset".into()),
    }
    match std::env::var("DISPLAY") {
        Ok(value) if !value.is_empty() => lines.push(format!("[ok]   DISPLAY={value}")),
        _ => lines.push("[info] DISPLAY is unset".into()),
    }
    match std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
        Ok(sig) if !sig.is_empty() => lines.push("[ok]   Hyprland IPC signature is set".into()),
        _ => lines.push("[info] Hyprland IPC signature is unset. Fullscreen pause on Wayland then depends on zwlr_foreign_toplevel_manager_v1.".into()),
    }
    match std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        Ok(value) if !value.is_empty() => lines.push("[ok]   session bus is set (MPRIS)".into()),
        _ => lines.push(
            "[warn] DBUS_SESSION_BUS_ADDRESS is unset. MPRIS (VLC, Spotify) will not be visible."
                .into(),
        ),
    }
    match which("yt-dlp") {
        Some(path) => lines.push(format!(
            "[ok]   yt-dlp: {} (YouTube page URLs only)",
            path.display()
        )),
        None => lines.push(
            "[info] yt-dlp is not installed. YouTube frame acquisition is unavailable.".into(),
        ),
    }
    match which("pw-cat") {
        Some(path) => lines.push(format!("[ok]   pw-cat: {}", path.display())),
        None => lines.push(
            "[info] pw-cat is not installed. Music-mode reaction cannot read PipeWire.".into(),
        ),
    }

    let runtime = paths::runtime_dir();
    if runtime.exists() || std::fs::create_dir_all(&runtime).is_ok() {
        lines.push(format!("[ok]   runtime directory: {}", runtime.display()));
    } else {
        lines.push(format!("[fail] cannot create {}", runtime.display()));
        fatal = true;
    }
    if let Some(pid) = read_pid() {
        if pid_alive(pid) {
            lines.push(format!("[ok]   daemon is running (pid {pid})"));
        } else {
            lines.push(format!("[info] stale pid file for {pid}"));
        }
    } else {
        lines.push("[info] daemon is not running".into());
    }

    if Command::new("systemctl").arg("--version").output().is_ok() {
        lines
            .push("[info] systemctl is installed. The unit in contrib/systemd is optional.".into());
    } else {
        lines.push(
            "[info] systemctl is not installed. Use the runit service or `mwp start --foreground`."
                .into(),
        );
    }
    lines.push("[ok]   no telemetry. Rendering stays on this machine.".into());
    Report { lines, fatal }
}

pub fn print(report: &Report) {
    for line in &report.lines {
        println!("{line}");
    }
}
