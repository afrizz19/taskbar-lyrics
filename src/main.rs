#![cfg_attr(windows, windows_subsystem = "windows")]

use clap::{Args, Parser};
use std::path::PathBuf;
use std::sync::Arc;
use taskbar_lyrics::cache::LyricsCache;
use taskbar_lyrics::config::{default_cache_dir, load_or_create_config};
use taskbar_lyrics::lyrics::client::{LookupOutcome, LyricsClient};
use taskbar_lyrics::media::RawMediaTrack;
use taskbar_lyrics::media::normalize::normalize_track;
use tokio::sync::Mutex;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "taskbar-lyrics",
    version,
    about = "Windows 10/11 taskbar karaoke lyrics powered by BetterLyrics API and SMTC"
)]
struct Cli {
    /// Custom path to config.toml
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Print effective configuration as TOML and exit
    #[arg(long)]
    print_config: bool,

    /// Query BetterLyrics API (and configured fallbacks) from the terminal and exit
    #[command(flatten)]
    test_query: Option<TestQueryArgs>,
}

#[derive(Debug, Args)]
struct TestQueryArgs {
    /// Song title to look up in CLI test mode
    #[arg(long, requires = "artist")]
    song: Option<String>,

    /// Artist name to look up in CLI test mode
    #[arg(long)]
    artist: Option<String>,

    /// Optional album name
    #[arg(long)]
    album: Option<String>,

    /// Optional track duration in seconds
    #[arg(long)]
    duration: Option<u32>,

    /// Optional simulated source app (e.g. chrome.exe, Spotify.exe)
    #[arg(long, default_value = "Spotify.exe")]
    app: String,
}

#[cfg(windows)]
fn attach_parent_console_if_cli() {
    if std::env::args_os().len() > 1 {
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(
                windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
    }
}

fn main() {
    #[cfg(windows)]
    attach_parent_console_if_cli();

    let is_cli = std::env::args_os().len() > 1;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    if !is_cli && cfg!(windows) {
        let log_path = taskbar_lyrics::config::default_log_path();
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(file) = std::fs::File::create(&log_path) {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .with_ansi(false)
                .with_writer(Arc::new(file))
                .init();
        } else {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .init();
        }
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .init();
    }

    let cli = Cli::parse();
    let (cfg, config_path) = load_or_create_config(cli.config.as_deref());

    if cli.print_config {
        println!("# Config path: {}", config_path.display());
        match toml::to_string_pretty(&cfg) {
            Ok(s) => println!("{s}"),
            Err(e) => eprintln!("Failed to serialize config: {e}"),
        }
        return;
    }

    let cache = Arc::new(Mutex::new(LyricsCache::new(
        default_cache_dir(),
        cfg.cache.enabled,
        cfg.cache.positive_ttl_hours,
        cfg.cache.negative_ttl_minutes,
        cfg.cache.max_memory_entries,
    )));

    if let Some(tq) = cli.test_query
        && let (Some(song), Some(artist)) = (tq.song, tq.artist)
    {
        run_test_query(
            cfg,
            cache,
            RawMediaTrack {
                app_id: tq.app.clone(),
                app_display_name: tq.app,
                title: song,
                artist,
                album: tq.album.unwrap_or_default(),
                duration_ms: u64::from(tq.duration.unwrap_or(0)) * 1000,
                video_id: None,
            },
        );
        return;
    }

    #[cfg(windows)]
    {
        if let Err(err) = taskbar_lyrics::win::run(cfg, config_path, cache) {
            tracing::error!("Application exited with error: {err}");
            std::process::exit(1);
        }
    }

    #[cfg(not(windows))]
    {
        eprintln!(
            "The taskbar overlay GUI targets Windows 10/11 (SMTC + Direct2D taskbar overlay).\n\
             On non-Windows hosts, you can test lyrics lookup & parsing with:\n\
             \n  taskbar-lyrics --song \"Blinding Lights\" --artist \"The Weeknd\" --album \"After Hours\" --duration 200"
        );
    }
}

fn run_test_query(
    cfg: taskbar_lyrics::config::AppConfig,
    cache: Arc<Mutex<LyricsCache>>,
    raw: RawMediaTrack,
) {
    let norm = normalize_track(&raw);
    println!("Normalized candidates:");
    for (i, c) in norm.candidates.iter().enumerate() {
        println!(
            "  [{i}] song={:?} artist={:?} album={:?} duration={:?}s",
            c.song, c.artist, c.album, c.duration_secs
        );
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    rt.block_on(async move {
        let client = LyricsClient::new(cfg, cache).expect("LyricsClient");
        match client.fetch_candidates(&norm.candidates).await {
            LookupOutcome::Found { doc, from_cache } => {
                println!(
                    "\nResult: {} | sync={:?} | lines={} | from_cache={}",
                    doc.source.display_name(),
                    doc.sync_kind,
                    doc.lines.len(),
                    from_cache
                );
                if let Some(attr) = &doc.attribution {
                    println!(
                        "Attribution: {} | song={:?} | submitter={:?} ({:?})",
                        attr.provider_name, attr.song_url, attr.submitter_name, attr.submitter_url
                    );
                }
                for line in doc.lines.iter().take(15) {
                    println!(
                        "  [{:>6}ms -> {:>6}ms] {} (words: {})",
                        line.start_ms,
                        line.end_ms,
                        line.text,
                        line.words.len()
                    );
                }
                if doc.lines.len() > 15 {
                    println!("  ... ({} more lines)", doc.lines.len() - 15);
                }
            }
            LookupOutcome::NotFound { reason } => {
                eprintln!("\nNot found: {reason}");
                std::process::exit(2);
            }
            LookupOutcome::TransientError { reason } => {
                eprintln!("\nTransient error: {reason}");
                std::process::exit(3);
            }
        }
    });
}
