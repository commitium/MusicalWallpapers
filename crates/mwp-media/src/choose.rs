//! Pick one playback session when several players are active.
//!
//! A playing source outranks a paused one. Within that, an explicit local
//! file outranks mpv, then VLC, then the browser extension, then Spotify and
//! other MPRIS players.

use super::source::{classify_location, FrameSource};
use super::Probe;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RankSource {
    Explicit,
    Mpv,
    Vlc,
    Browser,
    Spotify,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Playing,
    Paused,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    None,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlayerSnapshot {
    pub source: RankSource,
    pub player: String,
    pub title: String,
    pub playback: Playback,
    pub kind: MediaKind,
    pub frames: FrameSource,
    pub artwork: Option<String>,
    pub position: Option<Duration>,
    pub rate: f64,
    pub video_size: Option<(u32, u32)>,
}

#[derive(Debug, Clone)]
pub struct ExplicitPlay {
    pub path: String,
    /// `None` means `path` is a page or media URL, classified by `classify_location`.
    pub probe: Option<Probe>,
}

#[derive(Debug, Default)]
pub struct Candidates {
    pub explicit: Option<ExplicitPlay>,
    pub mpv: Option<PlayerSnapshot>,
    pub mpris: Vec<PlayerSnapshot>,
    pub browser: Option<PlayerSnapshot>,
}

#[derive(Debug, Clone)]
pub struct Chosen {
    pub player: PlayerSnapshot,
}

pub fn choose(candidates: &Candidates) -> Option<Chosen> {
    let mut all: Vec<PlayerSnapshot> = Vec::new();
    if let Some(explicit) = &candidates.explicit {
        if let Some(player) = explicit_player(explicit) {
            all.push(player);
        }
    }
    if let Some(mpv) = &candidates.mpv {
        all.push(mpv.clone());
    }
    all.extend(candidates.mpris.iter().cloned());
    if let Some(browser) = &candidates.browser {
        all.push(browser.clone());
    }
    all.retain(|player| player.playback != Playback::Stopped && player.kind != MediaKind::None);
    all.sort_by_key(rank);
    all.into_iter().next().map(|player| Chosen { player })
}

fn rank(player: &PlayerSnapshot) -> (u8, u8) {
    let playing = match player.playback {
        Playback::Playing => 0,
        Playback::Paused => 1,
        Playback::Stopped => 2,
    };
    let source = match player.source {
        RankSource::Explicit => 0,
        RankSource::Mpv => 1,
        RankSource::Vlc => 2,
        RankSource::Browser => 3,
        RankSource::Spotify => 4,
        RankSource::Other => 5,
    };
    (playing, source)
}

fn explicit_player(explicit: &ExplicitPlay) -> Option<PlayerSnapshot> {
    if explicit.probe.is_none() {
        let frames = classify_location(&explicit.path, &explicit.path);
        let kind = match &frames {
            FrameSource::YouTube(_) | FrameSource::Http(_) | FrameSource::File(_) => {
                MediaKind::Video
            }
            FrameSource::Unavailable(_) | FrameSource::None => return None,
        };
        return Some(PlayerSnapshot {
            source: RankSource::Explicit,
            player: "mwp play".into(),
            title: explicit.path.clone(),
            playback: Playback::Playing,
            kind,
            frames,
            artwork: None,
            position: None,
            rate: 1.0,
            video_size: None,
        });
    }
    let title = Path::new(&explicit.path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| explicit.path.clone());
    let (kind, frames, artwork) = match explicit.probe.as_ref()? {
        Probe::Video { .. } => (
            MediaKind::Video,
            FrameSource::File(explicit.path.clone()),
            None,
        ),
        Probe::Still { .. } => (
            MediaKind::Audio,
            FrameSource::None,
            Some(explicit.path.clone()),
        ),
        Probe::Audio { .. } => (MediaKind::Audio, FrameSource::None, None),
        Probe::Empty => return None,
    };
    Some(PlayerSnapshot {
        source: RankSource::Explicit,
        player: "mwp play".into(),
        title,
        playback: Playback::Playing,
        kind,
        frames,
        artwork,
        position: None,
        rate: 1.0,
        video_size: None,
    })
}

pub fn browser_player(
    kind: &str,
    title: &str,
    page_url: &str,
    current_src: &str,
    paused: bool,
    position: Option<Duration>,
    poster: &str,
    video_size: Option<(u32, u32)>,
) -> Option<PlayerSnapshot> {
    let media_kind = match kind {
        "video" => MediaKind::Video,
        "audio" => MediaKind::Audio,
        _ => return None,
    };
    let frames = if media_kind == MediaKind::Video {
        classify_location(page_url, current_src)
    } else {
        FrameSource::None
    };
    let artwork = if poster.is_empty() {
        None
    } else {
        Some(poster.to_string())
    };
    Some(PlayerSnapshot {
        source: RankSource::Browser,
        player: "browser".into(),
        title: title.to_string(),
        playback: if paused {
            Playback::Paused
        } else {
            Playback::Playing
        },
        kind: media_kind,
        frames,
        artwork,
        position,
        rate: 1.0,
        video_size,
    })
}

pub fn classify_mpris(
    identity: &str,
    desktop_entry: &str,
    url: &str,
    probe: Option<&Probe>,
    artwork: Option<String>,
) -> (RankSource, MediaKind, FrameSource) {
    let id = identity.to_ascii_lowercase();
    let desktop = desktop_entry.to_ascii_lowercase();
    let spotify = id.contains("spotify") || desktop.contains("spotify");
    let vlc = id.contains("vlc") || desktop.contains("vlc");
    let source = if spotify {
        RankSource::Spotify
    } else if vlc {
        RankSource::Vlc
    } else {
        RankSource::Other
    };
    if spotify {
        return (source, MediaKind::Audio, FrameSource::None);
    }
    if let Some(probe) = probe {
        match probe {
            Probe::Video { .. } => {
                let frames = if url.starts_with("http://") || url.starts_with("https://") {
                    FrameSource::Http(url.to_string())
                } else if !url.is_empty() {
                    FrameSource::File(url.to_string())
                } else {
                    FrameSource::Unavailable("player did not report a path".into())
                };
                return (source, MediaKind::Video, frames);
            }
            Probe::Audio { .. } | Probe::Still { .. } => {
                return (source, MediaKind::Audio, FrameSource::None);
            }
            Probe::Empty => {}
        }
    }
    match classify_location(url, url) {
        FrameSource::YouTube(page) => (source, MediaKind::Video, FrameSource::YouTube(page)),
        FrameSource::Http(url) => (source, MediaKind::Video, FrameSource::Http(url)),
        FrameSource::File(path) => (source, MediaKind::Video, FrameSource::File(path)),
        FrameSource::Unavailable(_) | FrameSource::None if artwork.is_some() => {
            (source, MediaKind::Audio, FrameSource::None)
        }
        other => (source, MediaKind::None, other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(source: RankSource, playback: Playback, kind: MediaKind) -> PlayerSnapshot {
        PlayerSnapshot {
            source,
            player: "p".into(),
            title: "t".into(),
            playback,
            kind,
            frames: FrameSource::None,
            artwork: None,
            position: None,
            rate: 1.0,
            video_size: None,
        }
    }

    #[test]
    fn playing_browser_beats_paused_mpv() {
        let chosen = choose(&Candidates {
            mpv: Some(player(RankSource::Mpv, Playback::Paused, MediaKind::Video)),
            browser: Some(player(
                RankSource::Browser,
                Playback::Playing,
                MediaKind::Video,
            )),
            ..Candidates::default()
        })
        .unwrap();
        assert_eq!(chosen.player.source, RankSource::Browser);
    }

    #[test]
    fn explicit_youtube_url_is_video() {
        let chosen = choose(&Candidates {
            explicit: Some(ExplicitPlay {
                path: "https://www.youtube.com/watch?v=abc".into(),
                probe: None,
            }),
            ..Candidates::default()
        })
        .unwrap();
        assert!(matches!(chosen.player.frames, FrameSource::YouTube(_)));
        assert_eq!(chosen.player.kind, MediaKind::Video);
    }

    #[test]
    fn explicit_file_beats_spotify() {
        let chosen = choose(&Candidates {
            explicit: Some(ExplicitPlay {
                path: "/tmp/clip.mp4".into(),
                probe: Some(Probe::Video {
                    width: 32,
                    height: 18,
                    duration: Some(Duration::from_secs(1)),
                }),
            }),
            mpris: vec![player(
                RankSource::Spotify,
                Playback::Playing,
                MediaKind::Audio,
            )],
            ..Candidates::default()
        })
        .unwrap();
        assert_eq!(chosen.player.source, RankSource::Explicit);
        assert!(matches!(chosen.player.frames, FrameSource::File(_)));
    }

    #[test]
    fn spotify_identity_is_audio_even_with_a_url() {
        let (source, kind, frames) = classify_mpris(
            "Spotify",
            "spotify",
            "https://open.spotify.com/track/1",
            None,
            Some("https://i.scdn.co/image/abc".into()),
        );
        assert_eq!(source, RankSource::Spotify);
        assert_eq!(kind, MediaKind::Audio);
        assert_eq!(frames, FrameSource::None);
    }
}
