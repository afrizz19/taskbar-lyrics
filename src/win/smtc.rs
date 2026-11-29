use crate::config::MediaConfig;
use crate::media::normalize::parse_browser_window_title;
use crate::media::{MediaSnapshot, PlaybackStatus, RawMediaTrack};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, IsWindowVisible};
use windows::core::BOOL;

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub app_id: String,
    pub display_name: String,
    pub status: PlaybackStatus,
}

#[derive(Debug, Clone, Copy)]
pub enum MediaCommand {
    TogglePlayPause,
    Next,
    Previous,
}

pub struct SmtcMonitor {
    manager: GlobalSystemMediaTransportControlsSessionManager,
    com_initialized: bool,
}

impl SmtcMonitor {
    pub fn new() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com_initialized = hr.is_ok();
        let op = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .map_err(|e| format!("SMTC RequestAsync failed: {e}"))?;
        let manager = op
            .join()
            .map_err(|e| format!("SMTC RequestAsync join failed: {e}"))?;

        Ok(Self {
            manager,
            com_initialized,
        })
    }

    pub fn poll(
        &self,
        cfg: &MediaConfig,
        pinned_app_id: Option<&str>,
    ) -> (Option<MediaSnapshot>, Vec<SessionSummary>) {
        let sessions = match self.manager.GetSessions() {
            Ok(list) => list,
            Err(_) => return (None, Vec::new()),
        };

        let current_app = self
            .manager
            .GetCurrentSession()
            .ok()
            .and_then(|s| s.SourceAppUserModelId().ok())
            .map(|h| h.to_string())
            .unwrap_or_default();

        let count = sessions.Size().unwrap_or(0);
        let mut summaries = Vec::with_capacity(count as usize);
        let mut candidates: Vec<(
            i32,
            GlobalSystemMediaTransportControlsSession,
            String,
            PlaybackStatus,
        )> = Vec::new();

        for i in 0..count {
            let Ok(session) = sessions.GetAt(i) else {
                continue;
            };
            let app_id = session
                .SourceAppUserModelId()
                .map(|h| h.to_string())
                .unwrap_or_default();
            let app_lower = app_id.to_ascii_lowercase();

            if cfg
                .ignored_apps
                .iter()
                .any(|ign| !ign.is_empty() && app_lower.contains(&ign.to_ascii_lowercase()))
            {
                continue;
            }

            let status = session
                .GetPlaybackInfo()
                .ok()
                .and_then(|info| info.PlaybackStatus().ok())
                .map(map_status)
                .unwrap_or(PlaybackStatus::Stopped);

            let display_name = friendly_app_name(&app_id);
            summaries.push(SessionSummary {
                app_id: app_id.clone(),
                display_name,
                status,
            });

            let mut score = match status {
                PlaybackStatus::Playing => 1000,
                PlaybackStatus::Paused => 400,
                PlaybackStatus::Stopped => 50,
            };

            if let Some(pinned) = pinned_app_id
                && app_id.eq_ignore_ascii_case(pinned)
            {
                score += 5000;
            }
            if !current_app.is_empty() && app_id.eq_ignore_ascii_case(&current_app) {
                score += 120;
            }
            for (idx, pref) in cfg.preferred_apps.iter().enumerate() {
                if !pref.is_empty() && app_lower.contains(&pref.to_ascii_lowercase()) {
                    score += (80 - (idx as i32 * 5)).max(10);
                    break;
                }
            }

            candidates.push((score, session, app_id, status));
        }

        candidates.sort_by_key(|a| std::cmp::Reverse(a.0));

        for (_, session, app_id, status) in candidates {
            if status == PlaybackStatus::Stopped && pinned_app_id.is_none() {
                continue;
            }
            if let Some(snap) = read_session_snapshot(&session, &app_id, status) {
                return (Some(snap), summaries);
            }
        }

        if cfg.enable_window_title_fallback
            && let Some(snap) = scan_window_title_fallback()
        {
            return (Some(snap), summaries);
        }

        (None, summaries)
    }

    pub fn send_command(&self, cmd: MediaCommand, pinned_app_id: Option<&str>) -> bool {
        let target = self.find_target_session(pinned_app_id);
        let Some(session) = target else {
            return false;
        };
        match cmd {
            MediaCommand::TogglePlayPause => session
                .TryTogglePlayPauseAsync()
                .and_then(|op| op.join())
                .unwrap_or(false),
            MediaCommand::Next => session
                .TrySkipNextAsync()
                .and_then(|op| op.join())
                .unwrap_or(false),
            MediaCommand::Previous => session
                .TrySkipPreviousAsync()
                .and_then(|op| op.join())
                .unwrap_or(false),
        }
    }

    fn find_target_session(
        &self,
        pinned_app_id: Option<&str>,
    ) -> Option<GlobalSystemMediaTransportControlsSession> {
        if let Some(pinned) = pinned_app_id
            && let Ok(sessions) = self.manager.GetSessions()
        {
            let n = sessions.Size().unwrap_or(0);
            for i in 0..n {
                if let Ok(s) = sessions.GetAt(i)
                    && let Ok(id) = s.SourceAppUserModelId()
                    && id.to_string().eq_ignore_ascii_case(pinned)
                {
                    return Some(s);
                }
            }
        }
        self.manager.GetCurrentSession().ok()
    }
}

impl Drop for SmtcMonitor {
    fn drop(&mut self) {
        if self.com_initialized {
            unsafe { CoUninitialize() };
        }
    }
}

fn read_session_snapshot(
    session: &GlobalSystemMediaTransportControlsSession,
    app_id: &str,
    status: PlaybackStatus,
) -> Option<MediaSnapshot> {
    let props = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = props.Title().map(|h| h.to_string()).unwrap_or_default();
    let artist = props.Artist().map(|h| h.to_string()).unwrap_or_default();
    let album = props
        .AlbumTitle()
        .map(|h| h.to_string())
        .unwrap_or_default();

    if title.trim().is_empty() && artist.trim().is_empty() {
        return None;
    }

    let timeline = session.GetTimelineProperties().ok();
    let (reported_pos_ms, duration_ms, last_updated_ticks) = match timeline {
        Some(tl) => {
            let pos_ticks = tl.Position().map(|t| t.Duration).unwrap_or(0).max(0);
            let end_ticks = tl.EndTime().map(|t| t.Duration).unwrap_or(0).max(0);
            let updated_ticks = tl.LastUpdatedTime().map(|dt| dt.UniversalTime).unwrap_or(0);
            (
                (pos_ticks / 10_000) as u64,
                (end_ticks / 10_000) as u64,
                updated_ticks,
            )
        }
        None => (0, 0, 0),
    };

    let playback_rate = session
        .GetPlaybackInfo()
        .ok()
        .and_then(|info| info.PlaybackRate().ok())
        .and_then(|r| r.Value().ok())
        .unwrap_or(1.0);

    let now_ticks = current_filetime_ticks();
    let smtc_elapsed_ms = if status == PlaybackStatus::Playing
        && last_updated_ticks > 0
        && now_ticks > last_updated_ticks
    {
        let diff_ms = ((now_ticks - last_updated_ticks) / 10_000) as u64;
        // Sanity cap to guard against apps leaving stale LastUpdatedTime across days
        if duration_ms > 0 {
            diff_ms.min(duration_ms)
        } else {
            diff_ms.min(600_000)
        }
    } else {
        0
    };

    Some(MediaSnapshot {
        track: RawMediaTrack {
            app_id: app_id.to_string(),
            app_display_name: friendly_app_name(app_id),
            title,
            artist,
            album,
            duration_ms,
            video_id: None,
        },
        status,
        reported_pos_ms,
        smtc_elapsed_ms,
        last_updated_ticks,
        playback_rate,
    })
}

fn current_filetime_ticks() -> i64 {
    let ft: FILETIME = unsafe { GetSystemTimeAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | (ft.dwLowDateTime as i64)
}

fn map_status(status: GlobalSystemMediaTransportControlsSessionPlaybackStatus) -> PlaybackStatus {
    match status {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => PlaybackStatus::Playing,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => PlaybackStatus::Paused,
        _ => PlaybackStatus::Stopped,
    }
}

pub fn friendly_app_name(app_id: &str) -> String {
    let lower = app_id.to_ascii_lowercase();
    if lower.contains("spotify") {
        "Spotify".to_string()
    } else if lower.contains("applemusic") {
        "Apple Music".to_string()
    } else if lower.contains("chrome") {
        "Chrome".to_string()
    } else if lower.contains("msedge") {
        "Edge".to_string()
    } else if lower.contains("firefox") {
        "Firefox".to_string()
    } else if lower.contains("brave") {
        "Brave".to_string()
    } else if lower.contains("tidal") {
        "Tidal".to_string()
    } else if lower.contains("musicbee") {
        "MusicBee".to_string()
    } else if lower.contains("foobar") {
        "foobar2000".to_string()
    } else if lower.contains("vlc") {
        "VLC".to_string()
    } else {
        app_id
            .rsplit('\\')
            .next()
            .unwrap_or(app_id)
            .split('!')
            .next()
            .unwrap_or(app_id)
            .trim_end_matches(".exe")
            .to_string()
    }
}

fn scan_window_title_fallback() -> Option<MediaSnapshot> {
    struct State {
        found: Option<MediaSnapshot>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = unsafe { &mut *(lparam.0 as *mut State) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut buf = [0u16; 512];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if len <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if let Some((artist, song)) = parse_browser_window_title(&title) {
            state.found = Some(MediaSnapshot {
                track: RawMediaTrack {
                    app_id: "browser.window".to_string(),
                    app_display_name: "Browser".to_string(),
                    title: song,
                    artist,
                    album: String::new(),
                    duration_ms: 0,
                    video_id: None,
                },
                status: PlaybackStatus::Playing,
                reported_pos_ms: 0,
                smtc_elapsed_ms: 0,
                last_updated_ticks: 0,
                playback_rate: 1.0,
            });
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut state = State { found: None };
    let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut state as *mut State as isize)) };
    state.found
}
