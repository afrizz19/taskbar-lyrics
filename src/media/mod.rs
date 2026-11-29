pub mod normalize;

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackStatus {
    Playing,
    Paused,
    Stopped,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawMediaTrack {
    pub app_id: String,
    pub app_display_name: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub video_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaSnapshot {
    pub track: RawMediaTrack,
    pub status: PlaybackStatus,
    pub reported_pos_ms: u64,
    /// Elapsed milliseconds since SMTC reported `reported_pos_ms`, if known from LastUpdatedTime.
    pub smtc_elapsed_ms: u64,
    pub last_updated_ticks: i64,
    pub playback_rate: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrackQuery {
    pub song: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_secs: Option<u32>,
    pub video_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PlaybackClock {
    track_fingerprint: String,
    status: PlaybackStatus,
    anchor_pos_ms: u64,
    anchor_instant: Instant,
    last_smtc_pos_ms: u64,
    last_smtc_ticks: i64,
    duration_ms: u64,
    playback_rate: f64,
}

impl PlaybackClock {
    pub fn from_snapshot(snap: &MediaSnapshot) -> Self {
        let rate = sanitize_rate(snap.playback_rate);
        let initial_pos = compute_effective_smtc_pos(
            snap.reported_pos_ms,
            snap.smtc_elapsed_ms,
            snap.track.duration_ms,
            snap.status,
            rate,
        );
        Self {
            track_fingerprint: track_fingerprint(&snap.track),
            status: snap.status,
            anchor_pos_ms: initial_pos,
            anchor_instant: Instant::now(),
            last_smtc_pos_ms: snap.reported_pos_ms,
            last_smtc_ticks: snap.last_updated_ticks,
            duration_ms: snap.track.duration_ms,
            playback_rate: rate,
        }
    }

    pub fn update(&mut self, snap: &MediaSnapshot) {
        let fp = track_fingerprint(&snap.track);
        let rate = sanitize_rate(snap.playback_rate);
        let now = Instant::now();

        if fp != self.track_fingerprint {
            *self = Self::from_snapshot(snap);
            return;
        }

        self.duration_ms = snap.track.duration_ms;
        self.playback_rate = rate;

        let smtc_pos = compute_effective_smtc_pos(
            snap.reported_pos_ms,
            snap.smtc_elapsed_ms,
            snap.track.duration_ms,
            snap.status,
            rate,
        );

        let timeline_changed = snap.reported_pos_ms != self.last_smtc_pos_ms
            || (snap.last_updated_ticks != 0 && snap.last_updated_ticks != self.last_smtc_ticks);
        let status_changed = snap.status != self.status;

        if status_changed || timeline_changed {
            let current_local = self.position_ms_at(now);
            let drift = smtc_pos.abs_diff(current_local);

            // Re-anchor immediately on seek, status transition, or drift > 220ms.
            // Ignore tiny jitter (<220ms) while actively playing so karaoke never jitters backwards.
            if status_changed
                || snap.status != PlaybackStatus::Playing
                || drift > 220
                || snap.reported_pos_ms < self.last_smtc_pos_ms
            {
                self.anchor_pos_ms = smtc_pos;
                self.anchor_instant = now;
            }
            self.last_smtc_pos_ms = snap.reported_pos_ms;
            self.last_smtc_ticks = snap.last_updated_ticks;
            self.status = snap.status;
        }
    }

    pub fn position_ms(&self) -> u64 {
        self.position_ms_at(Instant::now())
    }

    pub fn position_ms_at(&self, now: Instant) -> u64 {
        let pos = match self.status {
            PlaybackStatus::Playing => {
                let elapsed = now
                    .checked_duration_since(self.anchor_instant)
                    .unwrap_or(Duration::ZERO)
                    .as_secs_f64();
                let delta_ms = (elapsed * 1000.0 * self.playback_rate).round() as u64;
                self.anchor_pos_ms.saturating_add(delta_ms)
            }
            PlaybackStatus::Paused | PlaybackStatus::Stopped => self.anchor_pos_ms,
        };
        if self.duration_ms > 0 {
            pos.min(self.duration_ms)
        } else {
            pos
        }
    }

    pub fn status(&self) -> PlaybackStatus {
        self.status
    }
}

fn sanitize_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate > 0.1 && rate <= 4.0 {
        rate
    } else {
        1.0
    }
}

fn compute_effective_smtc_pos(
    reported_pos_ms: u64,
    smtc_elapsed_ms: u64,
    duration_ms: u64,
    status: PlaybackStatus,
    rate: f64,
) -> u64 {
    let pos = if status == PlaybackStatus::Playing && smtc_elapsed_ms > 0 {
        let extra = (smtc_elapsed_ms as f64 * rate).round() as u64;
        reported_pos_ms.saturating_add(extra)
    } else {
        reported_pos_ms
    };
    if duration_ms > 0 {
        pos.min(duration_ms)
    } else {
        pos
    }
}

pub fn track_fingerprint(track: &RawMediaTrack) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        track.app_id.to_lowercase(),
        track.title.trim(),
        track.artist.trim(),
        track.album.trim(),
        track.duration_ms / 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(pos_ms: u64, elapsed_ms: u64, status: PlaybackStatus) -> MediaSnapshot {
        MediaSnapshot {
            track: RawMediaTrack {
                app_id: "Spotify.exe".into(),
                app_display_name: "Spotify".into(),
                title: "Blinding Lights".into(),
                artist: "The Weeknd".into(),
                album: "After Hours".into(),
                duration_ms: 200_000,
                video_id: None,
            },
            status,
            reported_pos_ms: pos_ms,
            smtc_elapsed_ms: elapsed_ms,
            last_updated_ticks: 1000,
            playback_rate: 1.0,
        }
    }

    #[test]
    fn clock_extrapolates_and_pauses() {
        let s1 = snap(10_000, 2_500, PlaybackStatus::Playing);
        let mut clock = PlaybackClock::from_snapshot(&s1);
        let p = clock.position_ms();
        assert!((12_450..=12_700).contains(&p), "pos={p}");

        let s2 = snap(12_550, 0, PlaybackStatus::Paused);
        clock.update(&s2);
        assert_eq!(clock.position_ms(), 12_550);
    }

    #[test]
    fn clock_handles_seek_backward() {
        let s1 = snap(50_000, 0, PlaybackStatus::Playing);
        let mut clock = PlaybackClock::from_snapshot(&s1);
        let mut s2 = snap(10_000, 0, PlaybackStatus::Playing);
        s2.last_updated_ticks = 2000;
        clock.update(&s2);
        assert!(clock.position_ms() < 12_000);
    }
}
