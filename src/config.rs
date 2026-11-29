use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[derive(Default)]
pub struct AppConfig {
    pub api: ApiConfig,
    pub display: DisplayConfig,
    pub media: MediaConfig,
    pub cache: CacheConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ApiConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub unison_base_url: String,
    pub lrclib_base_url: String,
    pub enable_keyless_fallback: bool,
    pub enable_unison_fallback: bool,
    pub enable_lrclib_fallback: bool,
    pub request_timeout_secs: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Alignment {
    Auto,
    Left,
    Right,
    Center,
    Custom,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackdropMode {
    Never,
    OnHover,
    Always,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Auto,
    Dark,
    Light,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DisplayConfig {
    pub alignment: Alignment,
    pub custom_x: i32,
    pub custom_y: i32,
    pub max_width: u32,
    pub min_width: u32,
    pub margin_x: i32,
    pub font_family: String,
    pub font_size: f32,
    pub two_line: bool,
    pub show_transliteration: bool,
    pub karaoke_highlight: bool,
    pub show_backdrop: BackdropMode,
    pub click_through: bool,
    pub hide_in_fullscreen: bool,
    pub hide_when_paused: bool,
    pub pause_hide_delay_secs: u64,
    pub show_track_when_no_lyrics: bool,
    pub offset_ms: i64,
    pub theme: ThemeMode,
    pub use_accent_highlight: bool,
    pub active_color: Option<String>,
    pub inactive_color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MediaConfig {
    pub poll_interval_ms: u64,
    pub preferred_apps: Vec<String>,
    pub ignored_apps: Vec<String>,
    pub enable_window_title_fallback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CacheConfig {
    pub enabled: bool,
    pub positive_ttl_hours: u64,
    pub negative_ttl_minutes: u64,
    pub max_memory_entries: usize,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.betterlyrics.org".to_string(),
            api_key: None,
            unison_base_url: "https://unison.betterlyrics.org".to_string(),
            lrclib_base_url: "https://lrclib.net".to_string(),
            enable_keyless_fallback: true,
            enable_unison_fallback: true,
            enable_lrclib_fallback: true,
            request_timeout_secs: 8,
        }
    }
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            alignment: Alignment::Auto,
            custom_x: 0,
            custom_y: 0,
            max_width: 420,
            min_width: 180,
            margin_x: 12,
            font_family: "Segoe UI".to_string(),
            font_size: 13.5,
            two_line: false,
            show_transliteration: false,
            karaoke_highlight: true,
            show_backdrop: BackdropMode::OnHover,
            click_through: false,
            hide_in_fullscreen: true,
            hide_when_paused: true,
            pause_hide_delay_secs: 10,
            show_track_when_no_lyrics: true,
            offset_ms: 0,
            theme: ThemeMode::Auto,
            use_accent_highlight: false,
            active_color: None,
            inactive_color: None,
        }
    }
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: 150,
            preferred_apps: vec![
                "spotify".to_string(),
                "applemusic".to_string(),
                "music".to_string(),
                "tidal".to_string(),
                "chrome".to_string(),
                "msedge".to_string(),
                "firefox".to_string(),
                "brave".to_string(),
            ],
            ignored_apps: vec!["discord".to_string()],
            enable_window_title_fallback: true,
        }
    }
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            positive_ttl_hours: 168,
            negative_ttl_minutes: 60,
            max_memory_entries: 128,
        }
    }
}

impl ApiConfig {
    /// Returns the effective BetterLyrics API key from config or `BETTERLYRICS_API_KEY` env var.
    pub fn effective_api_key(&self) -> Option<String> {
        if let Some(key) = &self.api_key {
            let trimmed = key.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        std::env::var("BETTERLYRICS_API_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }
}

pub fn default_config_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("taskbar-lyrics").join("config.toml")
}

pub fn default_cache_dir() -> PathBuf {
    let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
    base.join("taskbar-lyrics").join("cache")
}

pub fn default_log_path() -> PathBuf {
    let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
    base.join("taskbar-lyrics").join("taskbar-lyrics.log")
}

pub fn load_or_create_config(path: Option<&Path>) -> (AppConfig, PathBuf) {
    let target = path.map(PathBuf::from).unwrap_or_else(default_config_path);

    if target.exists() {
        match fs::read_to_string(&target) {
            Ok(raw) => match toml::from_str::<AppConfig>(&raw) {
                Ok(mut cfg) => {
                    cfg.normalize();
                    return (cfg, target);
                }
                Err(err) => {
                    tracing::warn!(
                        "Failed to parse config at {}: {err}. Using defaults.",
                        target.display()
                    );
                }
            },
            Err(err) => {
                tracing::warn!(
                    "Failed to read config at {}: {err}. Using defaults.",
                    target.display()
                );
            }
        }
        return (AppConfig::default(), target);
    }

    let cfg = AppConfig::default();
    if let Err(err) = save_config(&cfg, &target) {
        tracing::debug!(
            "Could not write initial config at {}: {err}",
            target.display()
        );
    }
    (cfg, target)
}

pub fn save_config(cfg: &AppConfig, path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = toml::to_string_pretty(cfg)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let header = "# taskbar-lyrics configuration\n\
                  # Edit and choose 'Reload Config' from the tray menu to apply changes.\n\n";
    fs::write(path, format!("{header}{body}"))
}

impl AppConfig {
    pub fn normalize(&mut self) {
        self.api.base_url = self.api.base_url.trim().trim_end_matches('/').to_string();
        if self.api.base_url.is_empty() {
            self.api.base_url = ApiConfig::default().base_url;
        }
        self.api.unison_base_url = self
            .api
            .unison_base_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        self.api.lrclib_base_url = self
            .api
            .lrclib_base_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        self.api.request_timeout_secs = self.api.request_timeout_secs.clamp(2, 30);

        self.display.min_width = self.display.min_width.clamp(100, 800);
        self.display.max_width = self
            .display
            .max_width
            .max(self.display.min_width)
            .clamp(140, 1200);
        self.display.font_size = self.display.font_size.clamp(9.0, 28.0);
        self.media.poll_interval_ms = self.media.poll_interval_ms.clamp(50, 2000);
        self.cache.max_memory_entries = self.cache.max_memory_entries.clamp(8, 2048);
    }
}

/// Parses `#RRGGBB` or `#RRGGBBAA` into `(r, g, b, a)` normalized floats in `0.0..=1.0`.
pub fn parse_hex_color(s: &str) -> Option<(f32, f32, f32, f32)> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some((
                r as f32 / 255.0,
                g as f32 / 255.0,
                b as f32 / 255.0,
                a as f32 / 255.0,
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrip() {
        let cfg = AppConfig::default();
        let encoded = toml::to_string_pretty(&cfg).unwrap();
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(cfg, decoded);
    }

    #[test]
    fn hex_color_parsing() {
        assert_eq!(parse_hex_color("#ffffff"), Some((1.0, 1.0, 1.0, 1.0)));
        assert_eq!(
            parse_hex_color("#00000080").map(|(_, _, _, a)| (a * 255.0).round() as u8),
            Some(128)
        );
        assert_eq!(parse_hex_color("invalid"), None);
    }
}
