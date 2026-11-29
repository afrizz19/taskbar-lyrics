use crate::cache::{CachedResult, LyricsCache};
use crate::config::AppConfig;
use crate::lyrics::parser::{parse_lrc, parse_plain, parse_qrc, parse_ttml_full};
use crate::lyrics::{Attribution, LyricsDocument, LyricsSource};
use crate::media::normalize::normalize_track;
use crate::media::{RawMediaTrack, TrackQuery};
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Debug, Clone)]
pub enum LookupOutcome {
    Found {
        doc: LyricsDocument,
        from_cache: bool,
    },
    NotFound {
        reason: String,
    },
    TransientError {
        reason: String,
    },
}

#[derive(Debug, Deserialize)]
struct BetterLyricsResponse {
    ttml: Option<String>,
    #[allow(dead_code)]
    score: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ProviderLyricsResponse {
    lyrics: Option<String>,
    #[allow(dead_code)]
    provider: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UnisonEnvelope {
    success: bool,
    data: Option<UnisonData>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnisonData {
    video_id: Option<String>,
    format: Option<String>,
    lyrics: Option<String>,
    submitter: Option<UnisonSubmitter>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnisonSubmitter {
    display_name: Option<String>,
    key_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcLibRecord {
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
    duration: Option<f64>,
    instrumental: Option<bool>,
}

pub struct LyricsClient {
    http: Client,
    cfg: AppConfig,
    cache: Arc<Mutex<LyricsCache>>,
    betterlyrics_cooldown_until: Mutex<Option<Instant>>,
}

impl LyricsClient {
    pub fn new(cfg: AppConfig, cache: Arc<Mutex<LyricsCache>>) -> Result<Self, String> {
        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&format!("taskbar-lyrics/{}", env!("CARGO_PKG_VERSION")))
                .unwrap_or_else(|_| HeaderValue::from_static("taskbar-lyrics/0.1.0")),
        );

        let http = Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(cfg.api.request_timeout_secs))
            .build()
            .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

        Ok(Self {
            http,
            cfg,
            cache,
            betterlyrics_cooldown_until: Mutex::new(None),
        })
    }

    pub fn update_config(&mut self, cfg: AppConfig) {
        self.cfg = cfg;
    }

    pub async fn fetch_for_raw_track(&self, raw: &RawMediaTrack) -> LookupOutcome {
        let norm = normalize_track(raw);
        self.fetch_candidates(&norm.candidates).await
    }

    pub async fn fetch_for_query(&self, query: &TrackQuery) -> LookupOutcome {
        self.fetch_candidates(std::slice::from_ref(query)).await
    }

    pub async fn fetch_candidates(&self, candidates: &[TrackQuery]) -> LookupOutcome {
        if candidates.is_empty() {
            return LookupOutcome::NotFound {
                reason: "Empty track metadata".to_string(),
            };
        }

        let primary = &candidates[0];
        let cache_key = LyricsCache::make_key(
            &primary.song,
            &primary.artist,
            primary.album.as_deref(),
            primary.duration_secs,
        );

        // 1. Check local cache first
        {
            let mut cache = self.cache.lock().await;
            if let Some(cached) = cache.get(&cache_key) {
                return match cached {
                    CachedResult::Found(doc) => LookupOutcome::Found {
                        doc,
                        from_cache: true,
                    },
                    CachedResult::NotFound { reason } => LookupOutcome::NotFound { reason },
                };
            }
        }

        let mut had_transient_error = false;
        let mut last_error = String::from("Lyrics not available for this track");

        // 2. Try BetterLyrics primary endpoint (/getLyrics) across normalized candidates
        for cand in candidates {
            match self.query_betterlyrics_ttml(cand).await {
                StepResult::Found(doc) => {
                    let mut cache = self.cache.lock().await;
                    cache.put_found(&cache_key, doc.clone());
                    return LookupOutcome::Found {
                        doc,
                        from_cache: false,
                    };
                }
                StepResult::Miss(msg) => last_error = msg,
                StepResult::Transient(msg) => {
                    had_transient_error = true;
                    last_error = msg;
                }
            }
        }

        // 3. Keyless BetterLyrics fallback endpoints (/qq/getLyrics word sync -> /kugou/getLyrics line sync)
        if self.cfg.api.enable_keyless_fallback {
            for cand in candidates {
                for endpoint in ["qq", "kugou"] {
                    match self.query_betterlyrics_provider(cand, endpoint).await {
                        StepResult::Found(doc) => {
                            let mut cache = self.cache.lock().await;
                            cache.put_found(&cache_key, doc.clone());
                            return LookupOutcome::Found {
                                doc,
                                from_cache: false,
                            };
                        }
                        StepResult::Miss(msg) => last_error = msg,
                        StepResult::Transient(msg) => {
                            had_transient_error = true;
                            last_error = msg;
                        }
                    }
                }
            }
        }

        // 4. BetterLyrics Unison community fallback
        if self.cfg.api.enable_unison_fallback {
            for cand in candidates.iter().take(2) {
                match self.query_unison(cand).await {
                    StepResult::Found(doc) => {
                        let mut cache = self.cache.lock().await;
                        cache.put_found(&cache_key, doc.clone());
                        return LookupOutcome::Found {
                            doc,
                            from_cache: false,
                        };
                    }
                    StepResult::Miss(msg) => last_error = msg,
                    StepResult::Transient(msg) => {
                        had_transient_error = true;
                        last_error = msg;
                    }
                }
            }
        }

        // 5. LRCLIB fallback
        if self.cfg.api.enable_lrclib_fallback {
            for cand in candidates.iter().take(2) {
                match self.query_lrclib(cand).await {
                    StepResult::Found(doc) => {
                        let mut cache = self.cache.lock().await;
                        cache.put_found(&cache_key, doc.clone());
                        return LookupOutcome::Found {
                            doc,
                            from_cache: false,
                        };
                    }
                    StepResult::Miss(msg) => last_error = msg,
                    StepResult::Transient(msg) => {
                        had_transient_error = true;
                        last_error = msg;
                    }
                }
            }
        }

        if had_transient_error {
            LookupOutcome::TransientError { reason: last_error }
        } else {
            let mut cache = self.cache.lock().await;
            cache.put_not_found(&cache_key, last_error.clone());
            LookupOutcome::NotFound { reason: last_error }
        }
    }

    async fn query_betterlyrics_ttml(&self, cand: &TrackQuery) -> StepResult {
        if self.is_in_cooldown().await {
            return StepResult::Transient("BetterLyrics API rate-limit cooldown".to_string());
        }

        let api_key = self.cfg.api.effective_api_key();
        let tiers = build_query_tiers(cand);
        let mut seen_keys: HashSet<String> = HashSet::new();

        for (song, artist, album, dur, vid) in tiers {
            if song.is_empty() && artist.is_empty() {
                continue;
            }
            let dedup = format!("{song}|{artist}|{album:?}|{dur:?}|{vid:?}");
            if !seen_keys.insert(dedup) {
                continue;
            }

            let url = format!("{}/getLyrics", self.cfg.api.base_url);
            let mut params: Vec<(&str, String)> = Vec::with_capacity(5);
            if !song.is_empty() {
                params.push(("s", song.clone()));
            }
            if !artist.is_empty() {
                params.push(("a", artist.clone()));
            }
            if let Some(al) = album {
                params.push(("al", al));
            }
            if let Some(d) = dur {
                params.push(("d", d.to_string()));
            }
            if let Some(v) = vid {
                params.push(("videoId", v));
            }

            let mut req = self.http.get(&url).query(&params);
            if let Some(key) = &api_key {
                req = req.header("X-API-Key", key);
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(err) => {
                    return StepResult::Transient(format!("BetterLyrics network error: {err}"));
                }
            };

            let status = resp.status();
            let retry_after = parse_retry_after(&resp);
            let cache_status = resp
                .headers()
                .get("X-Cache-Status")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();

            if status == StatusCode::OK {
                match resp.json::<BetterLyricsResponse>().await {
                    Ok(body) => {
                        if let Some(ttml) = body.ttml.filter(|t| !t.trim().is_empty()) {
                            match parse_ttml_full(&ttml, LyricsSource::BetterLyricsTtml, None) {
                                Ok(doc) => return StepResult::Found(doc),
                                Err(err) => {
                                    tracing::warn!("TTML parse error from BetterLyrics: {err}");
                                    continue;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!("Failed decoding BetterLyrics JSON: {err}");
                        continue;
                    }
                }
            } else if status == StatusCode::TOO_MANY_REQUESTS {
                let wait_secs = retry_after.unwrap_or(15).clamp(1, 120);
                self.set_cooldown(Duration::from_secs(wait_secs)).await;
                return StepResult::Transient(format!(
                    "Rate limited (429), retry after {wait_secs}s"
                ));
            } else if status == StatusCode::SERVICE_UNAVAILABLE || status.is_server_error() {
                return StepResult::Transient(format!("BetterLyrics returned HTTP {status}"));
            } else if status == StatusCode::UNAUTHORIZED {
                // Uncached without API key — try next specificity tier (no album / no duration)
                // in case the entry exists in cache under fewer parameters.
                tracing::debug!(
                    "BetterLyrics 401 (cache miss, status={cache_status}) for s={song:?} a={artist:?}"
                );
                continue;
            } else if status == StatusCode::NOT_FOUND {
                // Negative hit or miss; try less specific tiers unless exact negative hit without album/dur
                tracing::debug!(
                    "BetterLyrics 404 (cache={cache_status}) for s={song:?} a={artist:?}"
                );
                continue;
            } else {
                continue;
            }
        }

        StepResult::Miss("No cached TTML match on BetterLyrics".to_string())
    }

    async fn query_betterlyrics_provider(&self, cand: &TrackQuery, provider: &str) -> StepResult {
        if self.is_in_cooldown().await {
            return StepResult::Transient("BetterLyrics cooldown active".to_string());
        }
        if cand.song.is_empty() && cand.artist.is_empty() {
            return StepResult::Miss("Missing song and artist".to_string());
        }

        // Try with album+duration, then without album (cache keys on /qq & /kugou are exact!)
        let mut variants = Vec::new();
        if cand.album.is_some() || cand.duration_secs.is_some() {
            variants.push((cand.album.clone(), cand.duration_secs));
        }
        if cand.album.is_some() {
            variants.push((None, cand.duration_secs));
        }
        variants.push((None, None));

        let mut seen = HashSet::new();
        for (album, dur) in variants {
            let dedup = format!("{album:?}|{dur:?}");
            if !seen.insert(dedup) {
                continue;
            }

            let url = format!("{}/{provider}/getLyrics", self.cfg.api.base_url);
            let mut params: Vec<(&str, String)> = Vec::new();
            if !cand.song.is_empty() {
                params.push(("s", cand.song.clone()));
            }
            if !cand.artist.is_empty() {
                params.push(("a", cand.artist.clone()));
            }
            if let Some(al) = album {
                params.push(("al", al));
            }
            if let Some(d) = dur {
                params.push(("d", d.to_string()));
            }

            let resp = match self.http.get(&url).query(&params).send().await {
                Ok(r) => r,
                Err(err) => {
                    return StepResult::Transient(format!("{provider} network error: {err}"));
                }
            };

            let status = resp.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                let wait_secs = parse_retry_after(&resp).unwrap_or(15).clamp(1, 120);
                self.set_cooldown(Duration::from_secs(wait_secs)).await;
                return StepResult::Transient(format!("{provider} rate limited (429)"));
            }
            if status.is_server_error() || status == StatusCode::SERVICE_UNAVAILABLE {
                return StepResult::Transient(format!("{provider} returned HTTP {status}"));
            }
            if status != StatusCode::OK {
                continue;
            }

            if let Ok(body) = resp.json::<ProviderLyricsResponse>().await
                && let Some(raw) = body.lyrics.filter(|s| !s.trim().is_empty())
            {
                let parsed = match provider {
                    "qq" => parse_qrc(
                        &raw,
                        LyricsSource::BetterLyricsQq,
                        Some(&cand.song),
                        Some(&cand.artist),
                    ),
                    _ => parse_lrc(&raw, LyricsSource::BetterLyricsKugou, None),
                };
                if let Ok(doc) = parsed {
                    return StepResult::Found(doc);
                }
            }
        }

        StepResult::Miss(format!("No lyrics on BetterLyrics /{provider}"))
    }

    async fn query_unison(&self, cand: &TrackQuery) -> StepResult {
        let base = &self.cfg.api.unison_base_url;
        if base.is_empty() {
            return StepResult::Miss("Unison disabled".to_string());
        }

        let url = format!("{base}/lyrics");
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(v) = &cand.video_id {
            params.push(("v", v.clone()));
        }
        if !cand.song.is_empty() {
            params.push(("song", cand.song.clone()));
        }
        if !cand.artist.is_empty() {
            params.push(("artist", cand.artist.clone()));
        }
        if let Some(al) = &cand.album {
            params.push(("album", al.clone()));
        }
        if let Some(d) = cand.duration_secs {
            params.push(("duration", d.to_string()));
        }
        if params.is_empty() {
            return StepResult::Miss("No Unison params".to_string());
        }

        let resp = match self.http.get(&url).query(&params).send().await {
            Ok(r) => r,
            Err(err) => return StepResult::Transient(format!("Unison network error: {err}")),
        };

        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE {
            return StepResult::Transient(format!("Unison returned HTTP {status}"));
        }
        if status != StatusCode::OK {
            return StepResult::Miss(format!("Unison HTTP {status}"));
        }

        let env: UnisonEnvelope = match resp.json().await {
            Ok(v) => v,
            Err(err) => return StepResult::Miss(format!("Unison invalid JSON: {err}")),
        };
        if !env.success {
            return StepResult::Miss("Unison returned success=false".to_string());
        }
        let Some(data) = env.data else {
            return StepResult::Miss("Unison missing data".to_string());
        };
        let Some(raw) = data.lyrics.filter(|s| !s.trim().is_empty()) else {
            return StepResult::Miss("Unison empty lyrics".to_string());
        };

        let song_url = data
            .video_id
            .as_ref()
            .map(|vid| format!("{base}/song/{vid}"));
        let (submitter_name, submitter_url) = match data.submitter {
            Some(sub) => {
                let name = sub.display_name.filter(|s| !s.trim().is_empty());
                let url = sub
                    .key_id
                    .filter(|s| !s.trim().is_empty())
                    .map(|id| format!("{base}/curator/{id}"));
                (name, url)
            }
            None => (None, None),
        };

        let attribution = Some(Attribution {
            provider_name: "Unison".to_string(),
            song_url,
            submitter_name,
            submitter_url,
        });

        let fmt = data.format.as_deref().unwrap_or("lrc").to_ascii_lowercase();
        let parsed = match fmt.as_str() {
            "ttml" => parse_ttml_full(&raw, LyricsSource::Unison, attribution),
            "lrc" => parse_lrc(&raw, LyricsSource::Unison, attribution),
            _ => Ok(parse_plain(&raw, LyricsSource::Unison, attribution)),
        };

        match parsed {
            Ok(doc) => StepResult::Found(doc),
            Err(err) => StepResult::Miss(format!("Unison parse failed: {err}")),
        }
    }

    async fn query_lrclib(&self, cand: &TrackQuery) -> StepResult {
        let base = &self.cfg.api.lrclib_base_url;
        if base.is_empty() || cand.song.is_empty() || cand.artist.is_empty() {
            return StepResult::Miss("LRCLIB skipped".to_string());
        }

        let get_url = format!("{base}/api/get");
        let mut params: Vec<(&str, String)> = vec![
            ("track_name", cand.song.clone()),
            ("artist_name", cand.artist.clone()),
        ];
        if let Some(al) = &cand.album {
            params.push(("album_name", al.clone()));
        }
        if let Some(d) = cand.duration_secs {
            params.push(("duration", d.to_string()));
        }

        let resp = match self.http.get(&get_url).query(&params).send().await {
            Ok(r) => r,
            Err(err) => return StepResult::Transient(format!("LRCLIB network error: {err}")),
        };

        if resp.status() == StatusCode::OK {
            if let Ok(rec) = resp.json::<LrcLibRecord>().await
                && let Some(doc) = decode_lrclib_record(&rec)
            {
                return StepResult::Found(doc);
            }
        } else if resp.status() == StatusCode::NOT_FOUND {
            // Fallback to /api/search by track + artist when exact /api/get misses
            let search_url = format!("{base}/api/search");
            let search_params = [
                ("track_name", cand.song.as_str()),
                ("artist_name", cand.artist.as_str()),
            ];
            if let Ok(sr) = self
                .http
                .get(&search_url)
                .query(&search_params)
                .send()
                .await
                && sr.status() == StatusCode::OK
                && let Ok(records) = sr.json::<Vec<LrcLibRecord>>().await
                && let Some(best) = pick_best_lrclib_record(&records, cand.duration_secs)
                && let Some(doc) = decode_lrclib_record(best)
            {
                return StepResult::Found(doc);
            }
        } else if resp.status() == StatusCode::TOO_MANY_REQUESTS || resp.status().is_server_error()
        {
            return StepResult::Transient(format!("LRCLIB HTTP {}", resp.status()));
        }

        StepResult::Miss("No lyrics on LRCLIB".to_string())
    }

    async fn is_in_cooldown(&self) -> bool {
        let guard = self.betterlyrics_cooldown_until.lock().await;
        matches!(*guard, Some(until) if Instant::now() < until)
    }

    async fn set_cooldown(&self, dur: Duration) {
        let mut guard = self.betterlyrics_cooldown_until.lock().await;
        *guard = Some(Instant::now() + dur);
    }
}

enum StepResult {
    Found(LyricsDocument),
    Miss(String),
    Transient(String),
}

type TierTuple = (String, String, Option<String>, Option<u32>, Option<String>);

fn build_query_tiers(cand: &TrackQuery) -> Vec<TierTuple> {
    let mut tiers = Vec::new();
    let s = cand.song.trim().to_string();
    let a = cand.artist.trim().to_string();

    // Tier 1: Full metadata (best cache hit & matching accuracy)
    tiers.push((
        s.clone(),
        a.clone(),
        cand.album.clone(),
        cand.duration_secs,
        cand.video_id.clone(),
    ));
    // Tier 2: Without album
    if cand.album.is_some() {
        tiers.push((
            s.clone(),
            a.clone(),
            None,
            cand.duration_secs,
            cand.video_id.clone(),
        ));
    }
    // Tier 3: Title + artist only
    if cand.album.is_some() || cand.duration_secs.is_some() {
        tiers.push((s, a, None, None, cand.video_id.clone()));
    }
    tiers
}

fn parse_retry_after(resp: &reqwest::Response) -> Option<u64> {
    resp.headers()
        .get("Retry-After")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn decode_lrclib_record(rec: &LrcLibRecord) -> Option<LyricsDocument> {
    if rec.instrumental == Some(true) {
        return None;
    }
    if let Some(synced) = rec
        .synced_lyrics
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && let Ok(doc) = parse_lrc(synced, LyricsSource::LrcLib, None)
    {
        return Some(doc);
    }
    if let Some(plain) = rec.plain_lyrics.as_deref().filter(|s| !s.trim().is_empty()) {
        let doc = parse_plain(plain, LyricsSource::LrcLib, None);
        if !doc.lines.is_empty() {
            return Some(doc);
        }
    }
    None
}

fn pick_best_lrclib_record(
    records: &[LrcLibRecord],
    target_dur_secs: Option<u32>,
) -> Option<&LrcLibRecord> {
    records
        .iter()
        .filter(|r| {
            r.synced_lyrics
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                || r.plain_lyrics
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
        })
        .filter(|r| match (target_dur_secs, r.duration) {
            (Some(target), Some(actual)) => (actual - target as f64).abs() <= 5.0,
            _ => true,
        })
        .max_by_key(|r| {
            let has_synced = r
                .synced_lyrics
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            let dur_penalty = match (target_dur_secs, r.duration) {
                (Some(t), Some(a)) => -((a - t as f64).abs().round() as i64),
                _ => 0,
            };
            (has_synced as i64, dur_penalty)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::SyncKind;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_server<F>(handler: F) -> String
    where
        F: Fn(&str) -> (u16, &'static str, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let (status, extra_headers, body) = handler(first_line);
                    let reason = match status {
                        200 => "OK",
                        401 => "Unauthorized",
                        404 => "Not Found",
                        429 => "Too Many Requests",
                        _ => "Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        format!("http://{addr}")
    }

    fn temp_cache() -> Arc<Mutex<LyricsCache>> {
        static CTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = CTR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "taskbar_lyrics_http_test_{id}_{}",
            std::process::id()
        ));
        Arc::new(Mutex::new(LyricsCache::new(dir, true, 24, 60, 16)))
    }

    #[tokio::test]
    async fn fetches_ttml_from_betterlyrics_and_caches() {
        let base = spawn_mock_server(|req_line| {
            if req_line.starts_with("GET /getLyrics?") {
                (
                    200,
                    "X-Cache-Status: HIT\r\n",
                    r#"{"ttml":"<tt xmlns=\"http://www.w3.org/ns/ttml\"><body><div><p begin=\"0:01.000\" end=\"0:03.000\"><span begin=\"0:01.000\" end=\"0:02.000\">Hello</span> <span begin=\"0:02.000\" end=\"0:03.000\">world</span></p></div></body></tt>"}"#.to_string(),
                )
            } else {
                (404, "", r#"{"error":"not found"}"#.to_string())
            }
        })
        .await;

        let mut cfg = AppConfig::default();
        cfg.api.base_url = base;
        cfg.api.enable_unison_fallback = false;
        cfg.api.enable_lrclib_fallback = false;

        let client = LyricsClient::new(cfg, temp_cache()).unwrap();
        let q = TrackQuery {
            song: "Hello".into(),
            artist: "World".into(),
            album: Some("Test".into()),
            duration_secs: Some(180),
            video_id: None,
        };

        match client.fetch_for_query(&q).await {
            LookupOutcome::Found { doc, from_cache } => {
                assert!(!from_cache);
                assert_eq!(doc.source, LyricsSource::BetterLyricsTtml);
                assert_eq!(doc.sync_kind, SyncKind::Syllable);
                assert_eq!(doc.lines[0].text, "Hello world");
            }
            other => panic!("expected Found, got {other:?}"),
        }

        // Second lookup comes from cache
        match client.fetch_for_query(&q).await {
            LookupOutcome::Found { from_cache, .. } => assert!(from_cache),
            other => panic!("expected cached Found, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn falls_back_to_qq_and_unison_on_401_uncached() {
        let bl_base = spawn_mock_server(|req_line| {
            if req_line.starts_with("GET /getLyrics?") {
                (
                    401,
                    "X-Cache-Status: MISS\r\n",
                    r#"{"error":"API key required"}"#.to_string(),
                )
            } else if req_line.starts_with("GET /qq/getLyrics?") {
                (
                    200,
                    "X-Provider: qq\r\n",
                    r#"{"lyrics":"[1000,2000]Word (1000,1000)sync(2000,1000)","provider":"qq"}"#
                        .to_string(),
                )
            } else {
                (404, "", r#"{"error":"not found"}"#.to_string())
            }
        })
        .await;

        let mut cfg = AppConfig::default();
        cfg.api.base_url = bl_base;
        cfg.api.enable_keyless_fallback = true;
        cfg.api.enable_unison_fallback = false;
        cfg.api.enable_lrclib_fallback = false;

        let client = LyricsClient::new(cfg, temp_cache()).unwrap();
        let q = TrackQuery {
            song: "Song".into(),
            artist: "Artist".into(),
            album: None,
            duration_secs: Some(200),
            video_id: None,
        };

        match client.fetch_for_query(&q).await {
            LookupOutcome::Found { doc, .. } => {
                assert_eq!(doc.source, LyricsSource::BetterLyricsQq);
                assert_eq!(doc.sync_kind, SyncKind::Word);
                assert_eq!(doc.lines[0].text, "Word sync");
            }
            other => panic!("expected QQ fallback Found, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn falls_back_to_unison_with_attribution_on_429() {
        let bl_base = spawn_mock_server(|_| {
            (
                429,
                "Retry-After: 5\r\nX-RateLimit-Type: exceeded\r\n",
                r#"{"error":"rate limited"}"#.to_string(),
            )
        })
        .await;
        let unison_base = spawn_mock_server(|req_line| {
            if req_line.starts_with("GET /lyrics?") {
                (
                    200,
                    "",
                    r#"{"success":true,"data":{"videoId":"abc123","format":"lrc","lyrics":"[00:01.00]Unison line","submitter":{"displayName":"boidu","keyId":"k99"}}}"#.to_string(),
                )
            } else {
                (404, "", "{}".to_string())
            }
        })
        .await;

        let mut cfg = AppConfig::default();
        cfg.api.base_url = bl_base;
        cfg.api.unison_base_url = unison_base;
        cfg.api.enable_keyless_fallback = true;
        cfg.api.enable_unison_fallback = true;
        cfg.api.enable_lrclib_fallback = false;

        let client = LyricsClient::new(cfg, temp_cache()).unwrap();
        let q = TrackQuery {
            song: "Track".into(),
            artist: "Artist".into(),
            album: None,
            duration_secs: None,
            video_id: None,
        };

        match client.fetch_for_query(&q).await {
            LookupOutcome::Found { doc, .. } => {
                assert_eq!(doc.source, LyricsSource::Unison);
                let attr = doc.attribution.unwrap();
                assert_eq!(attr.submitter_name.as_deref(), Some("boidu"));
                assert!(attr.song_url.unwrap().ends_with("/song/abc123"));
            }
            other => panic!("expected Unison fallback Found, got {other:?}"),
        }
    }
}
