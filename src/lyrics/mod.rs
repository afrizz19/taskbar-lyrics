pub mod client;
pub mod parser;
pub mod sync;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricsSource {
    BetterLyricsTtml,
    BetterLyricsQq,
    BetterLyricsKugou,
    Unison,
    LrcLib,
}

impl LyricsSource {
    pub fn display_name(&self) -> &'static str {
        match self {
            LyricsSource::BetterLyricsTtml => "BetterLyrics (TTML)",
            LyricsSource::BetterLyricsQq => "BetterLyrics (QQ)",
            LyricsSource::BetterLyricsKugou => "BetterLyrics (Kugou)",
            LyricsSource::Unison => "Unison",
            LyricsSource::LrcLib => "LRCLIB",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncKind {
    Syllable,
    Word,
    Line,
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribution {
    pub provider_name: String,
    pub song_url: Option<String>,
    pub submitter_name: Option<String>,
    pub submitter_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricWord {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub is_background: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub start_ms: u64,
    pub end_ms: u64,
    pub agent: Option<String>,
    pub text: String,
    pub transliteration: Option<String>,
    pub words: Vec<LyricWord>,
    pub bg_text: Option<String>,
    pub is_instrumental: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsDocument {
    pub source: LyricsSource,
    pub sync_kind: SyncKind,
    pub is_rtl: bool,
    pub language: Option<String>,
    pub attribution: Option<Attribution>,
    pub lines: Vec<LyricLine>,
}

impl LyricsDocument {
    pub fn is_synced(&self) -> bool {
        !matches!(self.sync_kind, SyncKind::Plain) && !self.lines.is_empty()
    }
}
