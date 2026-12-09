//! Media detection and frame acquisition.
//!
//! MPRIS, mpv's IPC socket, and the optional browser extension report
//! playback state. They do not provide pixels. Frames come from ffmpeg
//! reading a local file or a direct media URL the player already exposed.
//! YouTube page URLs can be resolved with yt-dlp when it is installed.
//! DRM hosts and browser media-source buffers are refused.

mod artwork;
mod audio;
mod choose;
mod decode;
mod download;
mod mpris;
mod mpv;
mod probe;
mod soundtrack;
mod source;

pub use artwork::{load_artwork, ArtError};
pub use asciilarp::decode_dimensions;
pub use audio::{rms_f32le, AudioMonitor, AudioState};
pub use choose::{
    browser_player, choose, Candidates, Chosen, ExplicitPlay, MediaKind, Playback, PlayerSnapshot,
    RankSource,
};
pub use decode::{ffmpeg_args, resolve_youtube, DecoderHandle, DecoderMsg, RawFrame};
pub use download::{download_path, DownloadPoll, VideoDownload};
pub use mpris::{
    pause_playing, poll_mpris, poll_mpris_address, resume_players, MprisError, MprisSnapshot,
};
pub use mpv::{poll_mpv, set_paused, MpvError, MpvSnapshot};
pub use probe::{probe_command_output, probe_path, Probe, ProbeError};
pub use soundtrack::Soundtrack;
pub use source::{classify_location, FrameSource, LocationKind};

use std::time::Duration;

pub fn browser_is_fresh(age: Duration, stale: Duration) -> bool {
    age <= stale
}
