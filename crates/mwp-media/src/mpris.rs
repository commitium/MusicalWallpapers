//! MPRIS clients on the session bus.
//!
//! VLC and Spotify both speak MPRIS on Linux. The interface carries playback
//! status, position, and metadata, including album art. It does not carry
//! video frames. Local paths from `xesam:url` are probed separately.

use std::collections::HashMap;
use std::time::Duration;

use zbus::blocking::connection::Builder;
use zbus::blocking::fdo::DBusProxy;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;

use crate::choose::{classify_mpris, MediaKind, Playback, PlayerSnapshot, RankSource};
use crate::probe::{file_url_to_path, probe_path, Probe};
use crate::source::FrameSource;

#[derive(Debug, thiserror::Error)]
pub enum MprisError {
    #[error("session bus is not available: {0}")]
    Bus(String),
}

#[derive(Debug, Clone)]
pub struct MprisSnapshot {
    pub players: Vec<PlayerSnapshot>,
}

/// Pause every MPRIS player that is currently playing. Returns the bus names
/// that were paused so they can be resumed.
pub fn pause_playing() -> Vec<String> {
    let Ok(conn) = Connection::session() else {
        return Vec::new();
    };
    let Ok(bus) = DBusProxy::new(&conn) else {
        return Vec::new();
    };
    let Ok(names) = bus.list_names() else {
        return Vec::new();
    };
    let mut paused = Vec::new();
    for name in names {
        let name = name.to_string();
        if !name.starts_with("org.mpris.MediaPlayer2.") {
            continue;
        }
        let Ok(player) = Proxy::new(
            &conn,
            name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        ) else {
            continue;
        };
        let status: String = player.get_property("PlaybackStatus").unwrap_or_default();
        if status != "Playing" {
            continue;
        }
        if player.call_noreply("Pause", &()).is_ok() {
            drop(player);
            paused.push(name);
        }
    }
    paused
}

pub fn resume_players(names: &[String]) {
    let Ok(conn) = Connection::session() else {
        return;
    };
    for name in names {
        let Ok(player) = Proxy::new(
            &conn,
            name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        ) else {
            continue;
        };
        let _ = player.call_noreply("Play", &());
    }
}

pub fn poll_mpris() -> Result<MprisSnapshot, MprisError> {
    let conn = Connection::session().map_err(|err| MprisError::Bus(err.to_string()))?;
    poll_connection(&conn)
}

pub fn poll_mpris_address(address: &str) -> Result<MprisSnapshot, MprisError> {
    let conn = Builder::address(address)
        .map_err(|err| MprisError::Bus(err.to_string()))?
        .build()
        .map_err(|err| MprisError::Bus(err.to_string()))?;
    poll_connection(&conn)
}

fn poll_connection(conn: &Connection) -> Result<MprisSnapshot, MprisError> {
    let bus = DBusProxy::new(conn).map_err(|err| MprisError::Bus(err.to_string()))?;
    let names = bus
        .list_names()
        .map_err(|err| MprisError::Bus(err.to_string()))?;
    let mut players = Vec::new();
    for name in names {
        let name = name.to_string();
        if !name.starts_with("org.mpris.MediaPlayer2.") {
            continue;
        }
        if let Some(player) = read_player(conn, &name) {
            players.push(player);
        }
    }
    Ok(MprisSnapshot { players })
}

fn read_player(conn: &Connection, name: &str) -> Option<PlayerSnapshot> {
    let root = Proxy::new(
        conn,
        name,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2",
    )
    .ok()?;
    let player = Proxy::new(
        conn,
        name,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    )
    .ok()?;
    let identity: String = root.get_property("Identity").unwrap_or_default();
    let desktop: String = root.get_property("DesktopEntry").unwrap_or_default();
    let status: String = player.get_property("PlaybackStatus").unwrap_or_default();
    let playback = match status.as_str() {
        "Playing" => Playback::Playing,
        "Paused" => Playback::Paused,
        _ => Playback::Stopped,
    };
    if playback == Playback::Stopped {
        return None;
    }
    let metadata: HashMap<String, OwnedValue> = player.get_property("Metadata").unwrap_or_default();
    let title = meta_string(&metadata, "xesam:title").unwrap_or_default();
    let url = meta_string(&metadata, "xesam:url").unwrap_or_default();
    let art = meta_string(&metadata, "mpris:artUrl");
    let length_us = meta_i64(&metadata, "mpris:length");
    let _ = length_us;
    let position_us: i64 = player.get_property("Position").unwrap_or(0);
    let rate: f64 = player.get_property("Rate").unwrap_or(1.0);
    let probe = probe_url(&url);
    let (source, kind, frames) = classify_mpris(
        &identity,
        &desktop,
        &local_url(&url),
        probe.as_ref(),
        art.clone(),
    );
    if kind == MediaKind::None && !matches!(frames, FrameSource::YouTube(_)) {
        return None;
    }
    let position = if position_us > 0 {
        Some(Duration::from_micros(position_us as u64))
    } else {
        None
    };
    Some(PlayerSnapshot {
        source: if source == RankSource::Other && identity.to_ascii_lowercase().contains("vlc") {
            RankSource::Vlc
        } else {
            source
        },
        player: if identity.is_empty() {
            name.to_string()
        } else {
            identity
        },
        title,
        playback,
        kind,
        frames,
        artwork: art,
        position,
        rate: if rate.is_finite() && rate > 0.0 {
            rate
        } else {
            1.0
        },
        video_size: None,
    })
}

fn local_url(url: &str) -> String {
    if let Some(path) = file_url_to_path(url) {
        return path.to_string_lossy().into_owned();
    }
    url.to_string()
}

fn probe_url(url: &str) -> Option<Probe> {
    let path = if let Some(path) = file_url_to_path(url) {
        path
    } else if url.starts_with('/') {
        std::path::PathBuf::from(url)
    } else {
        return None;
    };
    if !path.is_file() {
        return None;
    }
    probe_path(&path).ok()
}

fn meta_string(metadata: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    let value = metadata.get(key)?;
    string_value(value)
}

fn meta_i64(metadata: &HashMap<String, OwnedValue>, key: &str) -> Option<i64> {
    let value = metadata.get(key)?;
    i64::try_from(value.clone()).ok()
}

fn string_value(value: &OwnedValue) -> Option<String> {
    if let Ok(text) = <&str>::try_from(value) {
        return Some(text.to_string());
    }
    if let Ok(text) = String::try_from(value.clone()) {
        return Some(text);
    }
    if let Ok(list) = Vec::<String>::try_from(value.clone()) {
        return list.into_iter().next();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    struct Root;
    struct Player;

    #[zbus::interface(name = "org.mpris.MediaPlayer2")]
    impl Root {
        #[zbus(property)]
        fn identity(&self) -> &'static str {
            "VLC media player"
        }

        #[zbus(property)]
        fn desktop_entry(&self) -> &'static str {
            "vlc"
        }

        #[zbus(property)]
        fn can_quit(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn can_raise(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn has_track_list(&self) -> bool {
            false
        }
    }

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl Player {
        #[zbus(property)]
        fn playback_status(&self) -> &'static str {
            "Playing"
        }

        #[zbus(property)]
        fn rate(&self) -> f64 {
            1.0
        }

        #[zbus(property)]
        fn position(&self) -> i64 {
            1_500_000
        }

        #[zbus(property)]
        fn metadata(&self) -> HashMap<String, zbus::zvariant::Value<'static>> {
            let mut map = HashMap::new();
            map.insert("xesam:title".into(), zbus::zvariant::Value::from("Demo"));
            map.insert(
                "xesam:url".into(),
                zbus::zvariant::Value::from("https://www.youtube.com/watch?v=abc"),
            );
            map
        }
    }

    #[test]
    fn reads_a_player_from_a_private_bus() {
        let dir = std::env::temp_dir().join(format!("mwp-dbus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("bus");
        let mut daemon = Command::new("dbus-daemon")
            .args([
                "--session",
                "--nofork",
                "--print-address=1",
                "--address",
                &format!("unix:path={}", socket.display()),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon");
        let mut stdout = daemon.stdout.take().unwrap();
        let address = read_line_timeout(&mut stdout, Duration::from_secs(3)).expect("bus address");
        let _server = Builder::address(address.trim())
            .unwrap()
            .name("org.mpris.MediaPlayer2.vlc")
            .unwrap()
            .serve_at("/org/mpris/MediaPlayer2", Root)
            .unwrap()
            .serve_at("/org/mpris/MediaPlayer2", Player)
            .unwrap()
            .build()
            .unwrap();
        let snap = poll_mpris_address(address.trim()).unwrap();
        assert_eq!(snap.players.len(), 1);
        let player = &snap.players[0];
        assert_eq!(player.player, "VLC media player");
        assert_eq!(player.source, RankSource::Vlc);
        assert_eq!(player.kind, MediaKind::Video);
        assert!(matches!(player.frames, FrameSource::YouTube(_)));
        assert_eq!(player.playback, Playback::Playing);
        assert_eq!(player.position, Some(Duration::from_micros(1_500_000)));
        let _ = daemon.kill();
        let _ = daemon.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn read_line_timeout(reader: &mut impl std::io::Read, budget: Duration) -> Option<String> {
        let start = Instant::now();
        let mut out = Vec::new();
        let mut byte = [0u8; 1];
        while start.elapsed() < budget {
            match reader.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    if byte[0] == b'\n' {
                        break;
                    }
                    out.push(byte[0]);
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&out).trim().to_string())
        }
    }
}
