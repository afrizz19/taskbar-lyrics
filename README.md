# taskbar-lyrics

A lightweight, native **Windows 10 / 11** Rust application that displays synchronized **karaoke lyrics directly on your taskbar**, automatically detecting what is playing on **Spotify, YouTube, YouTube Music, Apple Music, browsers (Chrome, Edge, Firefox, Brave), VLC**, and any Windows SMTC-enabled player.

Powered by [**BetterLyrics API**](https://api.betterlyrics.org/) ([docs](https://docs.betterlyrics.org/)).

## Features

- **Native Windows 10 & 11 Taskbar Overlay**:
  - Hardware/software antialiased **Direct2D + DirectWrite** premultiplied-alpha rendering (`UpdateLayeredWindow`).
  - **Word & syllable-level karaoke highlight** with smooth 60fps progress fill and auto-scrolling for long lines.
  - Adapts automatically to **Windows Dark / Light taskbar themes**, DPI scaling (`PerMonitorV2`), centered vs. left-aligned Windows 11 taskbars, auto-hide taskbars, and hides during fullscreen videos/games.
  - **Zero external assets**: programmatic system tray icon with native right-click context menu.
- **Automatic Media Detection (SMTC + Smart Cleaning)**:
  - Detects **Spotify, YouTube, YouTube Music, Apple Music, Tidal, Chrome, Edge, Firefox, Brave, MusicBee, foobar2000, VLC** via Windows **SMTC** (`GlobalSystemMediaTransportControlsSessionManager`), plus a browser window-title fallback.
  - Extrapolates playback timestamps using SMTC `LastUpdatedTime` + a smooth monotonic playback clock for stutter-free karaoke sync.
  - Cleans YouTube/browser clutter (`- Topic`, `VEVO`, `(Official Video)`, `[4K Remaster]`, `Artist - Song` splits, `feat.` suffixes).
- **Resilient BetterLyrics API & Fallback Pipeline**:
  1. **Local Memory + Disk Cache** (`%LOCALAPPDATA%\taskbar-lyrics\cache`) with configurable TTLs.
  2. **`https://api.betterlyrics.org/getLyrics`** — syllable-synced TTML (preserving inter-span spaces, background vocals `x-bg`, RTL languages, and transliterations; supports optional `X-API-Key`).
  3. **Keyless BetterLyrics endpoints** — `/qq/getLyrics` (word-level QRC) and `/kugou/getLyrics` (line-level LRC), which work without an API key even on cache misses.
  4. **Unison** (`https://unison.betterlyrics.org/lyrics`) — community lyrics with full song/submitter attribution links in the context menu and end-of-song credit.
  5. **LRCLIB** (`https://lrclib.net`) — synced/plain LRC fallback.

## Building & Running (Windows)

### Option 1: Download from GitHub Actions / Releases (No Rust install required)

- **CI Builds**: Every push to `main` runs [`.github/workflows/ci.yml`](.github/workflows/ci.yml) on `windows-latest` and uploads `taskbar-lyrics.exe` as the **`taskbar-lyrics-windows-x86_64`** workflow artifact under the **Actions** tab.
- **GitHub Releases**: Pushing a version tag (e.g. `git tag v0.1.0 && git push origin v0.1.0`) or manually running the **Release** workflow ([`.github/workflows/release.yml`](.github/workflows/release.yml)) attaches `taskbar-lyrics-windows-x86_64.exe` directly to a GitHub Release.

### Option 2: Build locally with Cargo

```powershell
cargo build --release
.\target\release\taskbar-lyrics.exe
```

Double-clicking `taskbar-lyrics.exe` runs silently in the background with a system tray icon and taskbar lyrics widget.

### CLI Diagnostic Mode (Windows & Linux)

You can test track normalization and BetterLyrics API lookup directly from a terminal:

```bash
cargo run -- --song "Blinding Lights" --artist "The Weeknd" --album "After Hours" --duration 200
```

Print the active configuration:

```bash
cargo run -- --print-config
```

## Configuration

On first launch, a default config file is created at:

- Windows: `%APPDATA%\taskbar-lyrics\config.toml`
- Linux: `~/.config/taskbar-lyrics/config.toml`

Key options:

```toml
[api]
base_url = "https://api.betterlyrics.org"
# Optional: or set BETTERLYRICS_API_KEY environment variable
# api_key = "..."
enable_keyless_fallback = true   # /qq/getLyrics & /kugou/getLyrics
enable_unison_fallback = true    # unison.betterlyrics.org
enable_lrclib_fallback = true    # lrclib.net

[display]
alignment = "auto"               # auto | left | right | center | custom
two_line = false
karaoke_highlight = true
show_transliteration = false
click_through = false
hide_in_fullscreen = true
offset_ms = 0
theme = "auto"                   # auto | dark | light
```

Right-click the lyrics on the taskbar or the system tray icon at any time to:
- Play / Pause / Skip tracks
- Adjust sync offset (`-500ms`, `-100ms`, `+100ms`, `+500ms`)
- Switch alignment (`Auto`, `Left`, `Right`, `Center`) or **Unlock & Drag Position**
- Toggle Two-Line Mode, Karaoke Highlight, Romanization, Accent Highlight, Click-Through Mode
- Switch active media source when multiple players are running

## Acknowledgments

- Lyrics data powered by [**Better Lyrics**](https://betterlyrics.boidu.dev/) (`https://api.betterlyrics.org/` and `https://unison.betterlyrics.org/`).
- Fallback synced lyrics support via [**LRCLIB**](https://lrclib.net/).
