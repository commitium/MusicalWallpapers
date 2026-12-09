//! 16 FPS playback clock.
//!
//! asciiLarp animation is exactly 16 frames per second. One second divides
//! evenly into 62_500 microsecond periods, so the schedule does not drift
//! from rounding a repeating fraction.
//!
//! A frame is outdated once the next frame's deadline has arrived. Callers
//! discard those frames instead of queuing them. Sleep until [`FrameClock::deadline`]
//! when the next frame is still in the future; nothing here spins.

use asciilarp::{FPS, FRAME_PERIOD_US};
use std::time::{Duration, Instant};

pub const SEEK_GAP_US: u64 = 500_000;
/// Player follow restarts ffmpeg only for a real skip. Half-second MPRIS
/// jitter used to restart the decoder and made the wallpaper stutter.
pub const FOLLOW_SEEK_GAP_US: u64 = 2_000_000;

#[derive(Debug, Clone)]
pub struct FrameClock {
    origin: Instant,
    index: u64,
}

impl FrameClock {
    pub fn new(origin: Instant) -> Self {
        Self { origin, index: 0 }
    }

    pub fn index(&self) -> u64 {
        self.index
    }

    pub fn period() -> Duration {
        Duration::from_micros(FRAME_PERIOD_US)
    }

    pub fn fps() -> u32 {
        FPS
    }

    pub fn deadline(&self) -> Instant {
        self.origin + Duration::from_micros(FRAME_PERIOD_US.saturating_mul(self.index))
    }

    /// Frames whose presentation window has already closed.
    pub fn frames_to_drop(&self, now: Instant) -> u64 {
        let elapsed = now.saturating_duration_since(self.origin);
        let due = (elapsed.as_micros() as u64) / FRAME_PERIOD_US;
        due.saturating_sub(self.index)
    }

    pub fn advance(&mut self) {
        self.index = self.index.saturating_add(1);
    }

    pub fn reset(&mut self, origin: Instant) {
        self.origin = origin;
        self.index = 0;
    }
}

pub fn frames_between(from_us: u64, to_us: u64) -> u64 {
    to_us.saturating_sub(from_us) / FRAME_PERIOD_US
}

pub fn needs_seek(decoded_pts_us: u64, target_pts_us: u64) -> bool {
    decoded_pts_us.abs_diff(target_pts_us) > SEEK_GAP_US
}

pub fn player_jumped(presented_pts_us: u64, player_pts_us: u64) -> bool {
    presented_pts_us.abs_diff(player_pts_us) > FOLLOW_SEEK_GAP_US
}
