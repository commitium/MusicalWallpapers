//! Play the audio track of a file MusicalWallpapers is already showing.
//!
//! This is separate from the video decoder, which always uses `-an`. It is
//! only started when the user passes `--audio`, so a video that mpv or the
//! browser is already playing is not heard twice.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub struct Soundtrack {
    child: Child,
    program: String,
}

impl Soundtrack {
    pub fn open(path: &Path, start: Duration) -> Result<Self, String> {
        let plan = soundtrack_plan(path, start)?;
        let mut command = Command::new(&plan.program);
        command
            .args(&plan.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command
            .spawn()
            .map_err(|err| format!("could not start {}: {err}", plan.program))?;
        Ok(Self {
            child,
            program: plan.program,
        })
    }

    pub fn program(&self) -> &str {
        &self.program
    }
}

impl Drop for Soundtrack {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct SoundtrackPlan {
    pub program: String,
    pub args: Vec<String>,
}

pub fn soundtrack_plan(path: &Path, start: Duration) -> Result<SoundtrackPlan, String> {
    let file = path.display().to_string();
    let seconds = format!("{:.3}", start.as_secs_f64());
    if let Some(program) = which("ffplay") {
        let mut args = vec![
            "-nodisp".into(),
            "-autoexit".into(),
            "-loglevel".into(),
            "error".into(),
            "-vn".into(),
        ];
        if start > Duration::ZERO {
            args.push("-ss".into());
            args.push(seconds);
        }
        args.push(file);
        return Ok(SoundtrackPlan { program, args });
    }
    if let Some(program) = which("mpv") {
        let mut args = vec![
            "--no-video".into(),
            "--no-terminal".into(),
            "--really-quiet".into(),
            "--force-window=no".into(),
        ];
        if start > Duration::ZERO {
            args.push(format!("--start={seconds}"));
        }
        args.push("--".into());
        args.push(file);
        return Ok(SoundtrackPlan { program, args });
    }
    if let Some(program) = which("ffmpeg") {
        let mut args = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-nostdin".into(),
        ];
        if start > Duration::ZERO {
            args.push("-ss".into());
            args.push(seconds);
        }
        args.extend([
            "-i".into(),
            file,
            "-vn".into(),
            "-f".into(),
            "pulse".into(),
            "default".into(),
        ]);
        return Ok(SoundtrackPlan { program, args });
    }
    Err("install ffplay (from ffmpeg) or mpv to use --audio".into())
}

fn which(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_plays_audio_without_a_video_window() {
        let plan = soundtrack_plan(Path::new("/tmp/clip.mp4"), Duration::from_millis(1500))
            .expect("ffplay, mpv, or ffmpeg is installed in this environment");
        let joined = plan.args.join(" ");
        assert!(
            joined.contains("-vn") || joined.contains("--no-video"),
            "{joined}"
        );
        assert!(joined.contains("/tmp/clip.mp4"), "{joined}");
        assert!(
            joined.contains("1.500") || joined.contains("start=1.500"),
            "{joined}"
        );
        assert!(!joined.contains("-nodisp") || plan.program.ends_with("ffplay"));
    }
}
