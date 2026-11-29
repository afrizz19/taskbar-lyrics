pub mod overlay;
pub mod renderer;
pub mod smtc;
pub mod taskbar;
pub mod theme;
pub mod tray;

use crate::cache::LyricsCache;
use crate::config::AppConfig;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

pub fn run(
    cfg: AppConfig,
    config_path: PathBuf,
    cache: Arc<Mutex<LyricsCache>>,
) -> Result<(), String> {
    overlay::run_overlay(cfg, config_path, cache)
}
