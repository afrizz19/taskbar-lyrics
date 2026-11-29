use crate::media::{RawMediaTrack, TrackQuery};
use regex::Regex;
use std::sync::LazyLock;

static UNREAD_COUNT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\(\d+\)\s+").unwrap());

static BRACKET_NOISE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*[\(\[](?:official\s+(?:music\s+|lyric\s+|hd\s+|4k\s+)?(?:video|audio|visualizer)|music\s+video|lyric\s+video|lyrics?|audio(?:\s+only)?|visualizer|mv|pv|hd|hq|4k(?:\s+remaster)?|explicit|clean(?:\s+version)?|cc|sub\s+esp|español)[\)\]]",
    )
    .unwrap()
});

static PIPE_NOISE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*\|\s*(?:official\s+(?:music\s+|lyric\s+)?(?:video|audio)|lyric\s+video|lyrics?|(?:a\s+)?colors\s+show|tiny\s+desk(?:\s+concert)?|live\s+(?:session|performance)|vevo\s+live).*$",
    )
    .unwrap()
});

static TRAILING_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s+(?:official\s+(?:music\s+|lyric\s+)?(?:video|audio)|lyric\s+video|music\s+video)$",
    )
    .unwrap()
});

static FEAT_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*[\(\[]?\b(?:feat\.?|ft\.?|featuring|with)\s+[^\)\]]+[\)\]]?").unwrap()
});

static REMASTER_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*(?:-\s*(?:\d{4}\s+)?remaster(?:ed)?(?:\s+\d{4})?|\(\s*(?:\d{4}\s+)?remaster(?:ed)?(?:\s+\d{4})?\s*\)|\s*-\s*single(?:\s+version)?|\s*-\s*radio\s+edit|\(\s*radio\s+edit\s*\))$",
    )
    .unwrap()
});

static YOUTUBE_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*(?:-|—|\|)\s*youtube(?:\s+music)?(?:\s*(?:-|—)\s*(?:google\s+chrome|microsoft\s+edge|mozilla\s+firefox|brave|opera|vivaldi))?$").unwrap()
});

static BROWSER_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*(?:-|—)\s*(?:google\s+chrome|microsoft\s+edge|mozilla\s+firefox|brave|opera|vivaldi)$").unwrap()
});

static TOPIC_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*-\s*topic$").unwrap());

static VEVO_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)vevo$").unwrap());

static MULTI_SPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s{2,}").unwrap());

static CJK_QUOTED_TITLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?P<artist>.+?)\s*[「『](?P<song>[^」』]+)[」』]").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedTrack {
    pub primary: TrackQuery,
    pub candidates: Vec<TrackQuery>,
}

/// Cleans raw SMTC / window-title track info (YouTube, Spotify, Apple Music, browsers)
/// and produces an ordered list of normalized `TrackQuery` candidates.
pub fn normalize_track(raw: &RawMediaTrack) -> NormalizedTrack {
    let duration_secs = if raw.duration_ms >= 1000 {
        Some((raw.duration_ms as f64 / 1000.0).round() as u32)
    } else {
        None
    };

    let clean_album = clean_album_name(&raw.album);
    let mut clean_artist = clean_artist_name(&raw.artist);
    let mut clean_title = clean_title_noise(&raw.title);

    let mut candidates = Vec::<TrackQuery>::new();

    // Check CJK bracket pattern like: YOASOBI「アイドル」
    if let Some(caps) = CJK_QUOTED_TITLE_RE.captures(&clean_title) {
        let parsed_artist =
            clean_artist_name(caps.name("artist").map(|m| m.as_str()).unwrap_or(""));
        let parsed_song = clean_title_noise(caps.name("song").map(|m| m.as_str()).unwrap_or(""));
        if !parsed_song.is_empty() && !parsed_artist.is_empty() {
            push_unique(
                &mut candidates,
                TrackQuery {
                    song: parsed_song.clone(),
                    artist: parsed_artist.clone(),
                    album: clean_album.clone(),
                    duration_secs,
                    video_id: raw.video_id.clone(),
                },
            );
            clean_title = parsed_song;
            if clean_artist.is_empty() {
                clean_artist = parsed_artist;
            }
        }
    }

    // Check "Artist - Song" inside title (very common on YouTube & browsers)
    if let Some((left, right)) = split_artist_title(&clean_title) {
        let left_clean = clean_artist_name(left);
        let right_clean = clean_title_noise(right);
        let artist_is_placeholder =
            clean_artist.is_empty() || is_generic_source_artist(&clean_artist);
        let left_matches_artist =
            !clean_artist.is_empty() && fuzzy_same_artist(&left_clean, &clean_artist);
        let artist_is_channel = is_likely_youtube_channel(&raw.artist, &raw.app_id);

        if artist_is_placeholder || left_matches_artist {
            // High-confidence split: title contains "Artist - Song"
            let chosen_artist = if !left_clean.is_empty() {
                left_clean.clone()
            } else {
                clean_artist.clone()
            };
            push_unique(
                &mut candidates,
                TrackQuery {
                    song: right_clean.clone(),
                    artist: chosen_artist.clone(),
                    album: clean_album.clone(),
                    duration_secs,
                    video_id: raw.video_id.clone(),
                },
            );
            if !clean_artist.is_empty() && !left_matches_artist {
                push_unique(
                    &mut candidates,
                    TrackQuery {
                        song: clean_title.clone(),
                        artist: clean_artist.clone(),
                        album: clean_album.clone(),
                        duration_secs,
                        video_id: raw.video_id.clone(),
                    },
                );
            }
        } else if artist_is_channel {
            // YouTube channel differs from "Artist - Song" in video title (e.g. "COLORS" uploading "Artist - Song")
            push_unique(
                &mut candidates,
                TrackQuery {
                    song: right_clean.clone(),
                    artist: left_clean.clone(),
                    album: clean_album.clone(),
                    duration_secs,
                    video_id: raw.video_id.clone(),
                },
            );
            push_unique(
                &mut candidates,
                TrackQuery {
                    song: clean_title.clone(),
                    artist: clean_artist.clone(),
                    album: clean_album.clone(),
                    duration_secs,
                    video_id: raw.video_id.clone(),
                },
            );
        } else {
            // Spotify / Apple Music style where title legitimately contains " - " (e.g. "Part I - Intro")
            push_unique(
                &mut candidates,
                TrackQuery {
                    song: clean_title.clone(),
                    artist: clean_artist.clone(),
                    album: clean_album.clone(),
                    duration_secs,
                    video_id: raw.video_id.clone(),
                },
            );
            // Still add split variant as fallback in case it came from a browser video
            if !left_clean.is_empty() && !right_clean.is_empty() {
                push_unique(
                    &mut candidates,
                    TrackQuery {
                        song: right_clean,
                        artist: left_clean,
                        album: clean_album.clone(),
                        duration_secs,
                        video_id: raw.video_id.clone(),
                    },
                );
            }
        }
    }

    // Default direct candidate
    push_unique(
        &mut candidates,
        TrackQuery {
            song: clean_title.clone(),
            artist: clean_artist.clone(),
            album: clean_album.clone(),
            duration_secs,
            video_id: raw.video_id.clone(),
        },
    );

    // Strip "(feat. ...)" and "- Remastered ..." variants as lower-priority fallbacks
    let snapshot = candidates.clone();
    for c in snapshot {
        let no_remaster = strip_remaster_and_feat(&c.song);
        if !no_remaster.is_empty() && no_remaster != c.song {
            push_unique(
                &mut candidates,
                TrackQuery {
                    song: no_remaster,
                    artist: c.artist.clone(),
                    album: c.album.clone(),
                    duration_secs: c.duration_secs,
                    video_id: c.video_id.clone(),
                },
            );
        }
        // Also strip multi-artist comma list (e.g. "ROSÉ, Bruno Mars" -> "ROSÉ") as fallback
        if let Some(first_artist) = split_primary_artist(&c.artist) {
            push_unique(
                &mut candidates,
                TrackQuery {
                    song: c.song.clone(),
                    artist: first_artist,
                    album: c.album.clone(),
                    duration_secs: c.duration_secs,
                    video_id: c.video_id.clone(),
                },
            );
        }
    }

    let primary = candidates.first().cloned().unwrap_or_else(|| TrackQuery {
        song: raw.title.trim().to_string(),
        artist: raw.artist.trim().to_string(),
        album: clean_album,
        duration_secs,
        video_id: raw.video_id.clone(),
    });

    NormalizedTrack {
        primary,
        candidates,
    }
}

pub fn clean_title_noise(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    s = UNREAD_COUNT_RE.replace(&s, "").into_owned();
    s = BROWSER_SUFFIX_RE.replace(&s, "").into_owned();
    s = YOUTUBE_SUFFIX_RE.replace(&s, "").into_owned();
    s = PIPE_NOISE_RE.replace(&s, "").into_owned();
    // Apply bracket removal repeatedly in case multiple tags appear sequentially
    for _ in 0..3 {
        let next = BRACKET_NOISE_RE.replace_all(&s, "").into_owned();
        if next == s {
            break;
        }
        s = next;
    }
    s = TRAILING_TAG_RE.replace(&s, "").into_owned();
    s = MULTI_SPACE_RE.replace_all(s.trim(), " ").into_owned();
    s.trim().trim_matches(['"', '“', '”']).trim().to_string()
}

pub fn clean_artist_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if is_generic_source_artist(&s) {
        return String::new();
    }
    s = TOPIC_SUFFIX_RE.replace(&s, "").into_owned();
    if VEVO_SUFFIX_RE.is_match(&s) && !s.contains(' ') {
        let base = VEVO_SUFFIX_RE.replace(&s, "").into_owned();
        s = split_camel_case(&base);
    } else if VEVO_SUFFIX_RE.is_match(&s) {
        s = VEVO_SUFFIX_RE.replace(&s, "").trim().to_string();
    }
    s = MULTI_SPACE_RE.replace_all(s.trim(), " ").into_owned();
    s.trim().to_string()
}

fn clean_album_name(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty()
        || t.eq_ignore_ascii_case("youtube")
        || t.eq_ignore_ascii_case("youtube music")
        || t.eq_ignore_ascii_case("unknown album")
    {
        None
    } else {
        Some(t.to_string())
    }
}

fn strip_remaster_and_feat(song: &str) -> String {
    let s = FEAT_SUFFIX_RE.replace_all(song, "").into_owned();
    let s = REMASTER_SUFFIX_RE.replace(&s, "").into_owned();
    MULTI_SPACE_RE.replace_all(s.trim(), " ").trim().to_string()
}

fn split_primary_artist(artist: &str) -> Option<String> {
    for sep in [", ", " & ", " feat. ", " ft. ", " x ", " × "] {
        if let Some((head, _)) = artist.split_once(sep) {
            let trimmed = head.trim();
            if !trimmed.is_empty() && trimmed != artist.trim() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn split_artist_title(title: &str) -> Option<(&str, &str)> {
    for sep in [" - ", " — ", " – ", " | "] {
        if let Some((left, right)) = title.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if !l.is_empty() && !r.is_empty() {
                return Some((l, r));
            }
        }
    }
    None
}

fn is_generic_source_artist(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "" | "youtube"
            | "youtube music"
            | "google chrome"
            | "microsoft edge"
            | "mozilla firefox"
            | "firefox"
            | "chrome"
            | "msedge"
            | "brave"
            | "unknown"
            | "unknown artist"
    )
}

fn is_likely_youtube_channel(artist: &str, app_id: &str) -> bool {
    let app = app_id.to_ascii_lowercase();
    let is_browser = app.contains("chrome")
        || app.contains("msedge")
        || app.contains("edge")
        || app.contains("firefox")
        || app.contains("brave")
        || app.contains("opera")
        || app.contains("vivaldi");
    if !is_browser {
        return false;
    }
    let a = artist.trim();
    a.is_empty()
        || a.ends_with("VEVO")
        || a.ends_with("vevo")
        || a.ends_with("- Topic")
        || a.to_ascii_lowercase().contains("official")
        || a.to_ascii_lowercase().contains("records")
        || a.to_ascii_lowercase().contains("music")
        || a.to_ascii_lowercase().contains("tv")
}

fn fuzzy_same_artist(a: &str, b: &str) -> bool {
    let na: String = a
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    let nb: String = b
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    !na.is_empty() && !nb.is_empty() && (na == nb || na.contains(&nb) || nb.contains(&na))
}

fn split_camel_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    let mut prev_lower = false;
    for ch in s.chars() {
        if prev_lower && ch.is_uppercase() {
            out.push(' ');
        }
        prev_lower = ch.is_lowercase();
        out.push(ch);
    }
    out
}

fn push_unique(list: &mut Vec<TrackQuery>, q: TrackQuery) {
    if q.song.is_empty() && q.artist.is_empty() {
        return;
    }
    if !list.iter().any(|existing| {
        existing.song.eq_ignore_ascii_case(&q.song)
            && existing.artist.eq_ignore_ascii_case(&q.artist)
            && existing.album == q.album
    }) {
        list.push(q);
    }
}

/// Parses a browser window title (fallback when SMTC isn't active), e.g.:
/// `"(2) The Weeknd - Blinding Lights (Official Video) - YouTube — Google Chrome"`
pub fn parse_browser_window_title(window_title: &str) -> Option<(String, String)> {
    let trimmed = window_title.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.contains("youtube") && !lower.contains("spotify") {
        return None;
    }
    let cleaned = clean_title_noise(trimmed);
    if cleaned.is_empty()
        || cleaned.eq_ignore_ascii_case("youtube")
        || cleaned.eq_ignore_ascii_case("youtube music")
        || cleaned.eq_ignore_ascii_case("spotify")
        || cleaned.eq_ignore_ascii_case("spotify free")
        || cleaned.eq_ignore_ascii_case("spotify premium")
    {
        return None;
    }
    if let Some((artist, song)) = split_artist_title(&cleaned) {
        Some((artist.to_string(), song.to_string()))
    } else {
        Some((String::new(), cleaned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(app: &str, title: &str, artist: &str, album: &str, dur_s: u64) -> RawMediaTrack {
        RawMediaTrack {
            app_id: app.into(),
            app_display_name: app.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration_ms: dur_s * 1000,
            video_id: None,
        }
    }

    #[test]
    fn cleans_spotify_track() {
        let norm = normalize_track(&raw(
            "Spotify.exe",
            "Blinding Lights (feat. Someone) - Remastered 2020",
            "The Weeknd",
            "After Hours",
            200,
        ));
        assert_eq!(norm.primary.artist, "The Weeknd");
        assert_eq!(norm.primary.album.as_deref(), Some("After Hours"));
        assert_eq!(norm.primary.duration_secs, Some(200));
        assert!(norm.candidates.iter().any(|c| c.song == "Blinding Lights"));
    }

    #[test]
    fn cleans_youtube_vevo_and_official_video() {
        let norm = normalize_track(&raw(
            "chrome.exe",
            "The Weeknd - Blinding Lights (Official Video) [4K Remaster]",
            "TheWeekndVEVO",
            "",
            201,
        ));
        assert_eq!(norm.primary.artist, "The Weeknd");
        assert_eq!(norm.primary.song, "Blinding Lights");
        assert_eq!(norm.primary.album, None);
    }

    #[test]
    fn cleans_youtube_topic_channel() {
        let norm = normalize_track(&raw(
            "msedge.exe",
            "Espresso (Official Audio)",
            "Sabrina Carpenter - Topic",
            "Short n' Sweet",
            175,
        ));
        assert_eq!(norm.primary.artist, "Sabrina Carpenter");
        assert_eq!(norm.primary.song, "Espresso");
        assert_eq!(norm.primary.album.as_deref(), Some("Short n' Sweet"));
    }

    #[test]
    fn cleans_youtube_third_party_channel_title_split() {
        let norm = normalize_track(&raw(
            "firefox.exe",
            "Billie Eilish - BIRDS OF A FEATHER | A COLORS SHOW",
            "COLORS Official",
            "YouTube",
            210,
        ));
        assert_eq!(norm.primary.artist, "Billie Eilish");
        assert_eq!(norm.primary.song, "BIRDS OF A FEATHER");
        assert_eq!(norm.primary.album, None);
    }

    #[test]
    fn parses_browser_title_fallback() {
        let res = parse_browser_window_title(
            "(3) Rick Astley - Never Gonna Give You Up (Official Video) - YouTube — Google Chrome",
        );
        assert_eq!(
            res,
            Some(("Rick Astley".into(), "Never Gonna Give You Up".into()))
        );
    }
}
