use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mwp"))
}

fn ffmpeg(args: &[&str]) {
    let status = Command::new("ffmpeg")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("ffmpeg");
    assert!(status.success());
}

#[test]
fn render_writes_distinct_asciilarp_frames() {
    let root = std::env::temp_dir().join(format!("mwp-render-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let video = root.join("clip.mp4");
    ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=160x90:rate=16:duration=1",
        "-pix_fmt",
        "yuv420p",
        video.to_str().unwrap(),
    ]);
    let output = root.join("frames");
    let status = Command::new(bin())
        .args([
            "render",
            "--input",
            video.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
            "--frames",
            "8",
            "--columns",
            "20",
            "--block-width",
            "4",
            "--block-height",
            "4",
            "--temporal-threshold",
            "0",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let first = std::fs::read(output.join("frame-000.png")).unwrap();
    let later = std::fs::read(output.join("frame-007.png")).unwrap();
    assert_ne!(
        first, later,
        "asciiLarp frames of a moving source should differ"
    );
    let ansi = std::fs::read_to_string(output.join("frame-000.ansi.txt")).unwrap();
    assert!(ansi.contains('█'));
    assert!(ansi.contains("[38;2;"));
    assert!(output.join("sheet.png").is_file());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn headless_daemon_plays_a_local_video_at_a_human_pace() {
    let root = std::env::temp_dir().join(format!("mwp-daemon-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let runtime = root.join("run");
    let frames = root.join("frames");
    std::fs::create_dir_all(&runtime).unwrap();
    let video = root.join("clip.mp4");
    ffmpeg(&[
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=160x90:rate=30:duration=3",
        "-pix_fmt",
        "yuv420p",
        video.to_str().unwrap(),
    ]);
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "\
[mode]
default = \"auto\"

[asciilarp]
columns = 16
block_width = 4
block_height = 4
temporal_threshold = 0
background = \"#000000\"

[display]
backend = \"headless\"
headless_dir = \"{frames}\"

[media]
local_video = \"{video}\"
poll_ms = 200

[audio]
reactive = false
",
            frames = frames.display(),
            video = video.display(),
        ),
    )
    .unwrap();
    let mut child = Command::new(bin())
        .args([
            "start",
            "--foreground",
            "--config",
            config.to_str().unwrap(),
        ])
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("HOME", &root)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let mut saw = 0usize;
    let mut first_frames_at = None;
    let mut enough_frames_at = None;
    while started.elapsed() < Duration::from_secs(8) {
        saw = std::fs::read_dir(&frames)
            .map(|dir| dir.count())
            .unwrap_or(0);
        if saw >= 2 && first_frames_at.is_none() {
            first_frames_at = Some(Instant::now());
        }
        if saw >= 14 {
            enough_frames_at = Some(Instant::now());
            break;
        }
        if let Some(status) = child.try_wait().unwrap() {
            let mut err = String::new();
            if let Some(stderr) = child.stderr.as_mut() {
                use std::io::Read;
                stderr.read_to_string(&mut err).ok();
            }
            panic!("daemon exited {status}: {err}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = Command::new(bin())
        .args(["status", "--json"])
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("HOME", &root)
        .output()
        .unwrap();
    let body = String::from_utf8_lossy(&status.stdout);
    assert!(
        status.status.success(),
        "{body} {}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(body.contains("\"fps\": 24"), "{body}");
    assert!(
        body.contains("\"effective\": \"video\"") || body.contains("\"effective\": \"idle\""),
        "{body}"
    );
    let stop = Command::new(bin())
        .args(["stop"])
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("HOME", &root)
        .status()
        .unwrap();
    assert!(stop.success());
    let joined = child.wait().unwrap();
    assert!(joined.success(), "{joined}");
    let elapsed = enough_frames_at.expect("timed out waiting for frames")
        - first_frames_at.expect("no frames");
    assert!(
        elapsed >= Duration::from_millis(350),
        "frames arrived too quickly ({elapsed:?}); 24 FPS must sleep between frames"
    );
    assert!(saw >= 14, "expected several headless frames, saw {saw}");
    let latest = std::fs::read(frames.join("latest.ppm")).unwrap();
    assert!(latest.starts_with(b"P6\n"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn extension_does_not_touch_pixels_or_drm() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../extensions/browser");
    let content = std::fs::read_to_string(root.join("content.js"))
        .unwrap()
        .to_ascii_lowercase();
    for banned in [
        "getimagedata",
        "capturestream",
        "mediakeys",
        "widevine",
        "tabcapture",
    ] {
        assert!(
            !content.contains(banned),
            "{banned} must not appear in the extension"
        );
    }
}
