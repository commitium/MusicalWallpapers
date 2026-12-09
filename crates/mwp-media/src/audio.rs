//! Optional PipeWire monitor capture for music-mode reaction.
//!
//! `pw-cat` records the default sink's monitor. A monitor source is a tap on
//! audio that is already playing, so this does not open a playback stream and
//! does not duplicate the media. The helper is spawned only while music mode
//! is active and `audio.reactive` is set. Without `pw-cat` the effect stays off.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioState {
    Off,
    Unavailable(String),
    Active,
}

pub struct AudioMonitor {
    rms_bits: Arc<AtomicU32>,
    state: AudioState,
    child: Option<Child>,
    thread: Option<JoinHandle<()>>,
}

impl AudioMonitor {
    pub fn off() -> Self {
        Self {
            rms_bits: Arc::new(AtomicU32::new(0f32.to_bits())),
            state: AudioState::Off,
            child: None,
            thread: None,
        }
    }

    pub fn start() -> Self {
        let binary = match which(&["pw-cat", "pw-record"]) {
            Some(path) => path,
            None => {
                return Self {
                    rms_bits: Arc::new(AtomicU32::new(0f32.to_bits())),
                    state: AudioState::Unavailable(
                        "pw-cat was not found; audio-reactive mode needs PipeWire's pw-cat".into(),
                    ),
                    child: None,
                    thread: None,
                };
            }
        };
        let mut command = Command::new(&binary);
        if binary.ends_with("pw-record") {
            command.args(pw_record_args(false));
        } else {
            command.args(pw_record_args(true));
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                return Self {
                    rms_bits: Arc::new(AtomicU32::new(0f32.to_bits())),
                    state: AudioState::Unavailable(format!("failed to start {binary}: {err}")),
                    child: None,
                    thread: None,
                };
            }
        };
        let mut stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                return Self {
                    rms_bits: Arc::new(AtomicU32::new(0f32.to_bits())),
                    state: AudioState::Unavailable("pw-cat stdout was missing".into()),
                    child: None,
                    thread: None,
                };
            }
        };
        let rms_bits = Arc::new(AtomicU32::new(0f32.to_bits()));
        let shared = Arc::clone(&rms_bits);
        let thread = std::thread::Builder::new()
            .name("mwp-pipewire".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let level = rms_f32le(&buf[..n]);
                            shared.store(level.to_bits(), Ordering::Relaxed);
                        }
                        Err(_) => break,
                    }
                }
            })
            .ok();
        Self {
            rms_bits,
            state: AudioState::Active,
            child: Some(child),
            thread,
        }
    }

    pub fn state(&self) -> AudioState {
        self.state.clone()
    }

    pub fn rms(&self) -> f32 {
        f32::from_bits(self.rms_bits.load(Ordering::Relaxed))
    }

    pub fn label(&self) -> String {
        match &self.state {
            AudioState::Off => "off".into(),
            AudioState::Active => "active".into(),
            AudioState::Unavailable(reason) => format!("unavailable: {reason}"),
        }
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn pw_record_args(include_record_flag: bool) -> Vec<String> {
    let mut args = Vec::new();
    if include_record_flag {
        args.push("--record".into());
    }
    args.extend([
        "--target".into(),
        "@DEFAULT_AUDIO_SINK@.monitor".into(),
        "--rate".into(),
        "16000".into(),
        "--channels".into(),
        "1".into(),
        "--format".into(),
        "f32".into(),
        "--raw".into(),
        "-".into(),
    ]);
    args
}

pub fn rms_f32le(bytes: &[u8]) -> f32 {
    let mut count = 0usize;
    let mut sum = 0f32;
    for chunk in bytes.chunks_exact(4) {
        let sample = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if sample.is_finite() {
            sum += sample * sample;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        (sum / count as f32).sqrt()
    }
}

fn which(names: &[&str]) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_and_full_scale() {
        assert_eq!(rms_f32le(&[]), 0.0);
        let silence = [0u8; 16];
        assert_eq!(rms_f32le(&silence), 0.0);
        let mut loud = Vec::new();
        loud.extend_from_slice(&1f32.to_le_bytes());
        loud.extend_from_slice(&(-1f32).to_le_bytes());
        let level = rms_f32le(&loud);
        assert!((level - 1.0).abs() < 1e-5, "{level}");
    }

    #[test]
    fn record_command_taps_the_monitor_and_does_not_play() {
        let args = pw_record_args(true);
        assert!(args.contains(&"--record".into()));
        assert!(args.contains(&"@DEFAULT_AUDIO_SINK@.monitor".into()));
        assert!(!args.iter().any(|arg| arg == "--playback" || arg == "-p"));
    }
}
