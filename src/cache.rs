use crate::lyrics::LyricsDocument;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CachedResult {
    Found(LyricsDocument),
    NotFound { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheRecord {
    stored_at_secs: u64,
    ttl_secs: u64,
    result: CachedResult,
}

pub struct LyricsCache {
    dir: PathBuf,
    enabled: bool,
    positive_ttl_secs: u64,
    negative_ttl_secs: u64,
    max_memory_entries: usize,
    mem: HashMap<String, CacheRecord>,
    order: VecDeque<String>,
}

impl LyricsCache {
    pub fn new(
        dir: PathBuf,
        enabled: bool,
        positive_ttl_hours: u64,
        negative_ttl_minutes: u64,
        max_memory_entries: usize,
    ) -> Self {
        if enabled && let Err(err) = fs::create_dir_all(&dir) {
            tracing::warn!("Could not create cache dir {}: {err}", dir.display());
        }
        Self {
            dir,
            enabled,
            positive_ttl_secs: positive_ttl_hours.saturating_mul(3600),
            negative_ttl_secs: negative_ttl_minutes.saturating_mul(60),
            max_memory_entries: max_memory_entries.max(8),
            mem: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn make_key(
        song: &str,
        artist: &str,
        album: Option<&str>,
        duration_secs: Option<u32>,
    ) -> String {
        let s = song.trim().to_lowercase();
        let a = artist.trim().to_lowercase();
        let al = album.map(|v| v.trim().to_lowercase()).unwrap_or_default();
        let d = duration_secs.map(|v| v.to_string()).unwrap_or_default();
        let raw = format!("{s}|{a}|{al}|{d}");
        fnv1a_hex(&raw)
    }

    pub fn get(&mut self, key: &str) -> Option<CachedResult> {
        if !self.enabled {
            return None;
        }
        let now = now_unix_secs();

        if let Some(rec) = self.mem.get(key) {
            if !is_expired(rec, now) {
                return Some(rec.result.clone());
            }
            self.mem.remove(key);
        }

        let path = self.entry_path(key);
        let bytes = fs::read(&path).ok()?;
        let rec: CacheRecord = serde_json::from_slice(&bytes).ok()?;
        if is_expired(&rec, now) {
            let _ = fs::remove_file(&path);
            return None;
        }
        self.insert_memory(key.to_string(), rec.clone());
        Some(rec.result)
    }

    pub fn put_found(&mut self, key: &str, doc: LyricsDocument) {
        self.put_result(key, CachedResult::Found(doc), self.positive_ttl_secs);
    }

    pub fn put_not_found(&mut self, key: &str, reason: impl Into<String>) {
        self.put_result(
            key,
            CachedResult::NotFound {
                reason: reason.into(),
            },
            self.negative_ttl_secs,
        );
    }

    fn put_result(&mut self, key: &str, result: CachedResult, ttl_secs: u64) {
        if !self.enabled || ttl_secs == 0 {
            return;
        }
        let rec = CacheRecord {
            stored_at_secs: now_unix_secs(),
            ttl_secs,
            result,
        };
        self.insert_memory(key.to_string(), rec.clone());
        let path = self.entry_path(key);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_vec(&rec)
            && let Err(err) = fs::write(&path, json)
        {
            tracing::debug!("Failed writing cache file {}: {err}", path.display());
        }
    }

    pub fn clear(&mut self) -> std::io::Result<usize> {
        self.mem.clear();
        self.order.clear();
        let mut removed = 0usize;
        if self.dir.exists() {
            for entry in fs::read_dir(&self.dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("json")
                    && fs::remove_file(&path).is_ok()
                {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    fn insert_memory(&mut self, key: String, rec: CacheRecord) {
        if !self.mem.contains_key(&key) {
            if self.order.len() >= self.max_memory_entries
                && let Some(oldest) = self.order.pop_front()
            {
                self.mem.remove(&oldest);
            }
            self.order.push_back(key.clone());
        }
        self.mem.insert(key, rec);
    }
}

fn is_expired(rec: &CacheRecord, now_secs: u64) -> bool {
    now_secs.saturating_sub(rec.stored_at_secs) >= rec.ttl_secs
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::{LyricLine, LyricsSource, SyncKind};

    fn sample_doc() -> LyricsDocument {
        LyricsDocument {
            source: LyricsSource::BetterLyricsTtml,
            sync_kind: SyncKind::Syllable,
            is_rtl: false,
            language: Some("en".to_string()),
            attribution: None,
            lines: vec![LyricLine {
                start_ms: 1000,
                end_ms: 3000,
                agent: Some("v1".to_string()),
                text: "Hello world".to_string(),
                transliteration: None,
                words: vec![],
                bg_text: None,
                is_instrumental: false,
            }],
        }
    }

    #[test]
    fn cache_roundtrip_and_clear() {
        let tmp = std::env::temp_dir().join(format!("taskbar_lyrics_cache_{}", now_unix_secs()));
        let mut cache = LyricsCache::new(tmp.clone(), true, 24, 60, 4);
        let key = LyricsCache::make_key(
            "Blinding Lights",
            "The Weeknd",
            Some("After Hours"),
            Some(200),
        );
        assert!(cache.get(&key).is_none());

        cache.put_found(&key, sample_doc());
        match cache.get(&key) {
            Some(CachedResult::Found(doc)) => assert_eq!(doc.lines[0].text, "Hello world"),
            other => panic!("unexpected cache result: {other:?}"),
        }

        // Reload from disk with empty memory cache
        let mut cache2 = LyricsCache::new(tmp.clone(), true, 24, 60, 4);
        assert!(matches!(cache2.get(&key), Some(CachedResult::Found(_))));

        let removed = cache2.clear().unwrap();
        assert_eq!(removed, 1);
        assert!(cache2.get(&key).is_none());
        let _ = fs::remove_dir_all(&tmp);
    }
}
