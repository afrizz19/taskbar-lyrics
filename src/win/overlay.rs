use crate::cache::LyricsCache;
use crate::config::{
    Alignment, AppConfig, BackdropMode, default_log_path, load_or_create_config, save_config,
};
use crate::lyrics::LyricsDocument;
use crate::lyrics::client::{LookupOutcome, LyricsClient};
use crate::lyrics::sync::resolve_active_line;
use crate::media::normalize::normalize_track;
use crate::media::{MediaSnapshot, PlaybackClock, PlaybackStatus, track_fingerprint};
use crate::win::renderer::{RenderContent, TaskbarRenderer};
use crate::win::smtc::{MediaCommand, SessionSummary, SmtcMonitor};
use crate::win::taskbar::{TaskbarPlacement, compute_taskbar_placement};
use crate::win::theme::{RenderPalette, WindowsThemeInfo, query_windows_theme, resolve_palette};
use crate::win::tray::{
    CMD_ALIGN_AUTO, CMD_ALIGN_CENTER, CMD_ALIGN_LEFT, CMD_ALIGN_RIGHT, CMD_CLEAR_CACHE, CMD_EXIT,
    CMD_NEXT, CMD_OFFSET_MINUS_100, CMD_OFFSET_MINUS_500, CMD_OFFSET_PLUS_100, CMD_OFFSET_PLUS_500,
    CMD_OFFSET_RESET, CMD_OPEN_BETTERLYRICS, CMD_OPEN_CONFIG_DIR, CMD_OPEN_LOG,
    CMD_OPEN_UNISON_CURATOR, CMD_OPEN_UNISON_SONG, CMD_PLAY_PAUSE, CMD_PREV, CMD_RELOAD_CONFIG,
    CMD_SOURCE_AUTO, CMD_SOURCE_BASE, CMD_TOGGLE_ACCENT, CMD_TOGGLE_BACKDROP_ALWAYS,
    CMD_TOGGLE_CLICK_THROUGH, CMD_TOGGLE_DRAG_UNLOCK, CMD_TOGGLE_FULLSCREEN_HIDE,
    CMD_TOGGLE_KARAOKE, CMD_TOGGLE_TRANSLIT, CMD_TOGGLE_TWO_LINE, ContextMenuState, TrayIcon,
    WM_APP_TRAY, open_url_or_path, show_context_menu,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;
use tokio::sync::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GWL_EXSTYLE, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW, HWND_TOPMOST,
    IDC_ARROW, IDC_HAND, IDC_SIZEALL, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

const WM_APP_WAKE: u32 = WM_APP + 20;
const WM_MOUSELEAVE_CODE: u32 = 0x02A3;
const TIMER_RENDER_ID: usize = 1;
const TIMER_LAYOUT_ID: usize = 2;

pub enum UiEvent {
    SmtcTick {
        snapshot: Option<MediaSnapshot>,
        sessions: Vec<SessionSummary>,
    },
    LyricsFetched {
        fingerprint: String,
        outcome: LookupOutcome,
    },
    ConfigReloaded(AppConfig),
}

pub enum WorkerCommand {
    SendMedia(MediaCommand),
    SetPinnedApp(Option<String>),
    FetchLyrics {
        fingerprint: String,
        snapshot: MediaSnapshot,
    },
    UpdateConfig(AppConfig),
    ClearCache,
}

struct AppState {
    hwnd: HWND,
    cfg: AppConfig,
    config_path: PathBuf,
    win_theme: WindowsThemeInfo,
    palette: RenderPalette,
    placement: Option<TaskbarPlacement>,
    renderer: TaskbarRenderer,
    tray: TrayIcon,
    rx: Receiver<UiEvent>,
    worker_tx: Sender<WorkerCommand>,
    taskbar_created_msg: u32,

    // Playback & lyrics state
    current_fp: Option<String>,
    current_label: String,
    current_snap: Option<MediaSnapshot>,
    clock: Option<PlaybackClock>,
    paused_since: Option<Instant>,
    lyrics_doc: Option<LyricsDocument>,
    lyrics_status_note: Option<String>,
    sessions: Vec<SessionSummary>,
    pinned_app_id: Option<String>,

    // UI interaction state
    hovered: bool,
    tracking_leave: bool,
    drag_unlocked: bool,
    dragging: bool,
    drag_start_cursor: POINT,
    drag_start_win: POINT,
    moved_during_drag: bool,
    is_visible: bool,
    fast_timer: bool,
    last_render_key: String,
}

pub fn run_overlay(
    cfg: AppConfig,
    config_path: PathBuf,
    cache: Arc<Mutex<LyricsCache>>,
) -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let (ui_tx, ui_rx) = mpsc::channel::<UiEvent>();
    let (worker_tx, worker_rx) = mpsc::channel::<WorkerCommand>();

    let renderer = TaskbarRenderer::new()?;
    let win_theme = query_windows_theme();
    let palette = resolve_palette(&cfg.display, win_theme);
    let placement =
        compute_taskbar_placement(&cfg.display, win_theme, cfg.display.hide_in_fullscreen);

    let hinstance =
        unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW failed: {e}"))?;

    let class_name = w!("TaskbarLyricsOverlayClass");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: class_name,
        ..Default::default()
    };

    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err("RegisterClassExW failed".to_string());
    }

    let mut ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
    if cfg.display.click_through {
        ex_style |= WS_EX_TRANSPARENT;
    }

    let (init_x, init_y, init_w, init_h) = placement
        .filter(|p| p.visible)
        .map(|p| (p.x, p.y, p.width, p.height))
        .unwrap_or((0, 0, 320, 40));

    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
            w!("Taskbar Lyrics"),
            WS_POPUP,
            init_x,
            init_y,
            init_w,
            init_h,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

    let tray = TrayIcon::new(hwnd);
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

    // Start SMTC + Tokio lyrics background workers
    spawn_workers(cfg.clone(), cache, hwnd.0 as isize, ui_tx, worker_rx);

    let state = Box::new(AppState {
        hwnd,
        cfg,
        config_path,
        win_theme,
        palette,
        placement,
        renderer,
        tray,
        rx: ui_rx,
        worker_tx,
        taskbar_created_msg,
        current_fp: None,
        current_label: "No active media".to_string(),
        current_snap: None,
        clock: None,
        paused_since: None,
        lyrics_doc: None,
        lyrics_status_note: None,
        sessions: Vec::new(),
        pinned_app_id: None,
        hovered: false,
        tracking_leave: false,
        drag_unlocked: false,
        dragging: false,
        drag_start_cursor: POINT::default(),
        drag_start_win: POINT::default(),
        moved_during_drag: false,
        is_visible: false,
        fast_timer: false,
        last_render_key: String::new(),
    });

    let state_ptr = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        let _ = SetTimer(Some(hwnd), TIMER_RENDER_ID, 250, None);
        let _ = SetTimer(Some(hwnd), TIMER_LAYOUT_ID, 350, None);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // Clean up boxed state after WM_DESTROY / PostQuitMessage
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
        CoUninitialize();
    }

    Ok(())
}

fn spawn_workers(
    initial_cfg: AppConfig,
    cache: Arc<Mutex<LyricsCache>>,
    hwnd_raw: isize,
    ui_tx: Sender<UiEvent>,
    worker_rx: Receiver<WorkerCommand>,
) {
    let (smtc_cmd_tx, smtc_cmd_rx) = mpsc::channel::<(MediaCommand, Option<String>)>();
    let shared_media_cfg = Arc::new(std::sync::Mutex::new(initial_cfg.media.clone()));
    let shared_pinned = Arc::new(std::sync::Mutex::new(None::<String>));

    // 1. Dedicated MTA WinRT SMTC Poller Thread
    let smtc_cfg_ref = shared_media_cfg.clone();
    let smtc_pinned_ref = shared_pinned.clone();
    let smtc_ui_tx = ui_tx.clone();
    let (fetch_req_tx, mut fetch_req_rx) =
        tokio::sync::mpsc::unbounded_channel::<(String, MediaSnapshot)>();
    let smtc_fetch_tx = fetch_req_tx.clone();

    std::thread::Builder::new()
        .name("smtc-poller".to_string())
        .spawn(move || {
            let monitor = match SmtcMonitor::new() {
                Ok(m) => m,
                Err(err) => {
                    tracing::error!("Could not start SMTC monitor: {err}");
                    return;
                }
            };

            let mut last_fp: Option<String> = None;
            loop {
                while let Ok((cmd, pinned)) = smtc_cmd_rx.try_recv() {
                    monitor.send_command(cmd, pinned.as_deref());
                }

                let media_cfg = smtc_cfg_ref.lock().unwrap().clone();
                let pinned = smtc_pinned_ref.lock().unwrap().clone();
                let poll_ms = media_cfg.poll_interval_ms;

                let (snap, sessions) = monitor.poll(&media_cfg, pinned.as_deref());
                if let Some(ref s) = snap {
                    let fp = track_fingerprint(&s.track);
                    if last_fp.as_deref() != Some(fp.as_str()) {
                        last_fp = Some(fp.clone());
                        let _ = smtc_fetch_tx.send((fp, s.clone()));
                    }
                } else {
                    last_fp = None;
                }

                let _ = smtc_ui_tx.send(UiEvent::SmtcTick {
                    snapshot: snap,
                    sessions,
                });
                wake_ui(hwnd_raw);

                std::thread::sleep(std::time::Duration::from_millis(poll_ms));
            }
        })
        .expect("spawn smtc-poller thread");

    // 2. Tokio Lyrics Client & Command Dispatcher Thread
    std::thread::Builder::new()
        .name("lyrics-worker".to_string())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");

            rt.block_on(async move {
                let client = Arc::new(Mutex::new(
                    LyricsClient::new(initial_cfg, cache.clone()).expect("LyricsClient"),
                ));
                let active_fp = Arc::new(std::sync::Mutex::new(None::<String>));

                // Pump WorkerCommand channel
                let cmd_client = client.clone();
                let cmd_cache = cache.clone();
                let cmd_cfg_media = shared_media_cfg.clone();
                let cmd_pinned = shared_pinned.clone();
                let cmd_fetch_tx = fetch_req_tx.clone();
                let cmd_active_fp = active_fp.clone();

                tokio::spawn(async move {
                    loop {
                        while let Ok(cmd) = worker_rx.try_recv() {
                            match cmd {
                                WorkerCommand::SendMedia(mcmd) => {
                                    let pinned = cmd_pinned.lock().unwrap().clone();
                                    let _ = smtc_cmd_tx.send((mcmd, pinned));
                                }
                                WorkerCommand::SetPinnedApp(pinned) => {
                                    *cmd_pinned.lock().unwrap() = pinned;
                                }
                                WorkerCommand::FetchLyrics {
                                    fingerprint,
                                    snapshot,
                                } => {
                                    *cmd_active_fp.lock().unwrap() = Some(fingerprint.clone());
                                    let _ = cmd_fetch_tx.send((fingerprint, snapshot));
                                }
                                WorkerCommand::UpdateConfig(new_cfg) => {
                                    *cmd_cfg_media.lock().unwrap() = new_cfg.media.clone();
                                    cmd_client.lock().await.update_config(new_cfg);
                                }
                                WorkerCommand::ClearCache => {
                                    let _ = cmd_cache.lock().await.clear();
                                }
                            }
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                });

                // Process lyrics fetch queue (latest track wins!)
                while let Some((fp, snap)) = fetch_req_rx.recv().await {
                    // Drain any newer queued track so rapid skipping only fetches the latest track
                    let mut latest = (fp, snap);
                    while let Ok(newer) = fetch_req_rx.try_recv() {
                        latest = newer;
                    }
                    let (target_fp, target_snap) = latest;
                    *active_fp.lock().unwrap() = Some(target_fp.clone());

                    let outcome = {
                        let c = client.lock().await;
                        c.fetch_for_raw_track(&target_snap.track).await
                    };

                    // Only deliver if this track is still current
                    let still_current =
                        active_fp.lock().unwrap().as_deref() == Some(target_fp.as_str());
                    if still_current {
                        let _ = ui_tx.send(UiEvent::LyricsFetched {
                            fingerprint: target_fp,
                            outcome,
                        });
                        wake_ui(hwnd_raw);
                    }
                }
            });
        })
        .expect("spawn lyrics-worker thread");
}

fn wake_ui(hwnd_raw: isize) {
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    if !hwnd.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
        state.tray.add_or_readd(&state.current_label);
        state.refresh_layout(true);
        return LRESULT(0);
    }

    match msg {
        WM_APP_WAKE => {
            state.drain_events();
            state.render_frame(false);
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_RENDER_ID => {
                    state.drain_events();
                    state.render_frame(false);
                }
                TIMER_LAYOUT_ID => {
                    state.refresh_layout(false);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            state.win_theme = query_windows_theme();
            state.palette = resolve_palette(&state.cfg.display, state.win_theme);
            state.refresh_layout(true);
            state.render_frame(true);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cursor_id = if state.drag_unlocked {
                IDC_SIZEALL
            } else {
                IDC_HAND
            };
            unsafe {
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(Some(cur));
                }
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            if !state.hovered {
                state.hovered = true;
                state.render_frame(true);
            }
            if !state.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if unsafe { TrackMouseEvent(&mut tme) }.is_ok() {
                    state.tracking_leave = true;
                }
            }
            if state.dragging && state.drag_unlocked {
                let mut pt = POINT::default();
                if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                    let dx = pt.x - state.drag_start_cursor.x;
                    let dy = pt.y - state.drag_start_cursor.y;
                    if dx.abs() > 3 || dy.abs() > 3 {
                        state.moved_during_drag = true;
                    }
                    let new_x = state.drag_start_win.x + dx;
                    let new_y = state.drag_start_win.y + dy;
                    state.cfg.display.alignment = Alignment::Custom;
                    state.cfg.display.custom_x = new_x;
                    state.cfg.display.custom_y = new_y;
                    if let Some(pl) = state.placement.as_mut() {
                        pl.x = new_x;
                        pl.y = new_y;
                    }
                    state.render_frame(true);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_CODE => {
            state.hovered = false;
            state.tracking_leave = false;
            state.render_frame(true);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if state.drag_unlocked {
                let mut pt = POINT::default();
                if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                    state.dragging = true;
                    state.moved_during_drag = false;
                    state.drag_start_cursor = pt;
                    let (wx, wy) = state
                        .placement
                        .map(|p| (p.x, p.y))
                        .unwrap_or((state.cfg.display.custom_x, state.cfg.display.custom_y));
                    state.drag_start_win = POINT { x: wx, y: wy };
                    unsafe { SetCapture(hwnd) };
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.dragging {
                state.dragging = false;
                let _ = unsafe { ReleaseCapture() };
                if state.moved_during_drag {
                    let _ = save_config(&state.cfg, &state.config_path);
                    let _ = state
                        .worker_tx
                        .send(WorkerCommand::UpdateConfig(state.cfg.clone()));
                }
            } else {
                let _ = state
                    .worker_tx
                    .send(WorkerCommand::SendMedia(MediaCommand::TogglePlayPause));
            }
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            state.open_menu();
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let sub = lparam.0 as u32;
            if sub == WM_RBUTTONUP || sub == WM_CONTEXTMENU {
                state.open_menu();
            } else if sub == WM_LBUTTONUP {
                let _ = state
                    .worker_tx
                    .send(WorkerCommand::SendMedia(MediaCommand::TogglePlayPause));
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

impl AppState {
    fn drain_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                UiEvent::SmtcTick { snapshot, sessions } => {
                    self.sessions = sessions;
                    match snapshot {
                        Some(snap) => {
                            let fp = track_fingerprint(&snap.track);
                            let track_changed = self.current_fp.as_deref() != Some(fp.as_str());

                            if track_changed {
                                self.current_fp = Some(fp.clone());
                                self.lyrics_doc = None;
                                self.lyrics_status_note = None;
                                self.clock = Some(PlaybackClock::from_snapshot(&snap));
                                let norm = normalize_track(&snap.track);
                                self.current_label = if norm.primary.artist.is_empty() {
                                    norm.primary.song.clone()
                                } else {
                                    format!("{} — {}", norm.primary.song, norm.primary.artist)
                                };
                                self.tray.update_tooltip(&format!(
                                    "Taskbar Lyrics: {}",
                                    self.current_label
                                ));
                            } else if let Some(clock) = self.clock.as_mut() {
                                clock.update(&snap);
                            }

                            if snap.status == PlaybackStatus::Paused {
                                if self.paused_since.is_none() {
                                    self.paused_since = Some(Instant::now());
                                }
                            } else {
                                self.paused_since = None;
                            }
                            self.current_snap = Some(snap);
                        }
                        None => {
                            if self.current_snap.is_some() {
                                self.current_snap = None;
                                self.current_fp = None;
                                self.clock = None;
                                self.lyrics_doc = None;
                                self.lyrics_status_note = None;
                                self.paused_since = None;
                                self.current_label = "No active media".to_string();
                                self.tray.update_tooltip("Taskbar Lyrics (Idle)");
                            }
                        }
                    }
                }
                UiEvent::LyricsFetched {
                    fingerprint,
                    outcome,
                } => {
                    if self.current_fp.as_deref() == Some(fingerprint.as_str()) {
                        match outcome {
                            LookupOutcome::Found { doc, .. } => {
                                self.lyrics_doc = Some(doc);
                                self.lyrics_status_note = None;
                            }
                            LookupOutcome::NotFound { reason } => {
                                self.lyrics_doc = None;
                                self.lyrics_status_note = Some(reason);
                            }
                            LookupOutcome::TransientError { reason } => {
                                self.lyrics_doc = None;
                                self.lyrics_status_note = Some(reason);
                            }
                        }
                        self.last_render_key.clear();
                    }
                }
                UiEvent::ConfigReloaded(new_cfg) => {
                    self.apply_config(new_cfg);
                }
            }
        }
    }

    fn refresh_layout(&mut self, force: bool) {
        let new_pl = compute_taskbar_placement(
            &self.cfg.display,
            self.win_theme,
            self.cfg.display.hide_in_fullscreen,
        );
        if new_pl != self.placement {
            tracing::info!("Taskbar placement updated: {:?}", new_pl);
            self.placement = new_pl;
            self.last_render_key.clear();
        } else if force {
            self.placement = new_pl;
            self.last_render_key.clear();
        }
        // Keep overlay above taskbar if user clicked the taskbar recently
        if self.is_visible
            && let Some(pl) = self.placement
            && pl.visible
        {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    pl.x,
                    pl.y,
                    pl.width,
                    pl.height,
                    SWP_NOACTIVATE,
                );
            }
        }
    }

    fn render_frame(&mut self, force: bool) {
        let Some(pl) = self.placement else {
            self.set_visible(false);
            return;
        };
        if !pl.visible {
            self.set_visible(false);
            return;
        }

        let Some(snap) = &self.current_snap else {
            self.set_visible(false);
            return;
        };

        if snap.status == PlaybackStatus::Stopped {
            self.set_visible(false);
            return;
        }

        if self.cfg.display.hide_when_paused
            && snap.status == PlaybackStatus::Paused
            && let Some(since) = self.paused_since
            && since.elapsed().as_secs() >= self.cfg.display.pause_hide_delay_secs
        {
            self.set_visible(false);
            return;
        }

        let pos_ms = self.clock.as_ref().map(|c| c.position_ms()).unwrap_or(0);
        let active_view = self.lyrics_doc.as_ref().and_then(|doc| {
            resolve_active_line(
                doc,
                pos_ms,
                self.cfg.display.offset_ms,
                self.cfg.display.show_transliteration,
            )
        });

        let fallback_owned: Option<String>;
        let fallback_text = if active_view.is_none() {
            if self.cfg.display.show_track_when_no_lyrics {
                fallback_owned = Some(format!("♪ {}", self.current_label));
                fallback_owned.as_deref()
            } else {
                self.set_visible(false);
                return;
            }
        } else {
            None
        };

        let is_playing = snap.status == PlaybackStatus::Playing;
        let want_fast = is_playing && active_view.is_some();
        self.set_timer_speed(want_fast);

        // Avoid redundant redraws when paused or unchanged
        let render_key = match &active_view {
            Some(v) => format!(
                "{}|{}|{:.3}|{:.3}|{}|{}|{}x{}",
                v.line_index,
                v.text,
                v.line_progress,
                v.words.iter().map(|w| w.progress).sum::<f32>(),
                self.hovered,
                self.dragging,
                pl.width,
                pl.height
            ),
            None => format!(
                "fb|{}|{}|{}|{}x{}",
                fallback_text.unwrap_or(""),
                self.hovered,
                self.dragging,
                pl.width,
                pl.height
            ),
        };

        if !force && render_key == self.last_render_key {
            self.set_visible(true);
            return;
        }
        self.last_render_key = render_key;

        if let Err(err) = self.renderer.render_to_hwnd(
            self.hwnd,
            pl,
            &self.cfg.display,
            self.palette,
            RenderContent {
                active: active_view.as_ref(),
                fallback_text,
                hovered: self.hovered,
                dragging: self.dragging,
            },
        ) {
            tracing::warn!("Render error: {err}");
        }
        self.set_visible(true);
    }

    fn set_visible(&mut self, show: bool) {
        if show == self.is_visible {
            return;
        }
        self.is_visible = show;
        unsafe {
            let _ = ShowWindow(self.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            if show && let Some(pl) = self.placement {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    pl.x,
                    pl.y,
                    pl.width,
                    pl.height,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        }
        if !show {
            self.set_timer_speed(false);
        }
    }

    fn set_timer_speed(&mut self, fast: bool) {
        if fast == self.fast_timer {
            return;
        }
        self.fast_timer = fast;
        let interval = if fast { 16 } else { 250 };
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_RENDER_ID, interval, None);
        }
    }

    fn open_menu(&mut self) {
        let source_label = self.lyrics_doc.as_ref().map(|d| d.source.display_name());
        let attribution = self
            .lyrics_doc
            .as_ref()
            .and_then(|d| d.attribution.as_ref());

        let cmd = show_context_menu(
            self.hwnd,
            ContextMenuState {
                now_playing_label: &self.current_label,
                source_label,
                attribution,
                cfg: &self.cfg,
                drag_unlocked: self.drag_unlocked,
                sessions: &self.sessions,
                pinned_app_id: self.pinned_app_id.as_deref(),
            },
        );

        let Some(cmd_id) = cmd else {
            return;
        };

        let mut save_needed = false;
        match cmd_id {
            CMD_PLAY_PAUSE => {
                let _ = self
                    .worker_tx
                    .send(WorkerCommand::SendMedia(MediaCommand::TogglePlayPause));
            }
            CMD_PREV => {
                let _ = self
                    .worker_tx
                    .send(WorkerCommand::SendMedia(MediaCommand::Previous));
            }
            CMD_NEXT => {
                let _ = self
                    .worker_tx
                    .send(WorkerCommand::SendMedia(MediaCommand::Next));
            }
            CMD_OFFSET_MINUS_500 => {
                self.cfg.display.offset_ms -= 500;
                save_needed = true;
            }
            CMD_OFFSET_MINUS_100 => {
                self.cfg.display.offset_ms -= 100;
                save_needed = true;
            }
            CMD_OFFSET_RESET => {
                self.cfg.display.offset_ms = 0;
                save_needed = true;
            }
            CMD_OFFSET_PLUS_100 => {
                self.cfg.display.offset_ms += 100;
                save_needed = true;
            }
            CMD_OFFSET_PLUS_500 => {
                self.cfg.display.offset_ms += 500;
                save_needed = true;
            }
            CMD_ALIGN_AUTO => {
                self.cfg.display.alignment = Alignment::Auto;
                self.drag_unlocked = false;
                save_needed = true;
            }
            CMD_ALIGN_LEFT => {
                self.cfg.display.alignment = Alignment::Left;
                self.drag_unlocked = false;
                save_needed = true;
            }
            CMD_ALIGN_RIGHT => {
                self.cfg.display.alignment = Alignment::Right;
                self.drag_unlocked = false;
                save_needed = true;
            }
            CMD_ALIGN_CENTER => {
                self.cfg.display.alignment = Alignment::Center;
                self.drag_unlocked = false;
                save_needed = true;
            }
            CMD_TOGGLE_DRAG_UNLOCK => {
                self.drag_unlocked = !self.drag_unlocked;
                if self.drag_unlocked {
                    self.cfg.display.click_through = false;
                    self.update_click_through_style();
                }
            }
            CMD_TOGGLE_TWO_LINE => {
                self.cfg.display.two_line = !self.cfg.display.two_line;
                save_needed = true;
            }
            CMD_TOGGLE_KARAOKE => {
                self.cfg.display.karaoke_highlight = !self.cfg.display.karaoke_highlight;
                save_needed = true;
            }
            CMD_TOGGLE_TRANSLIT => {
                self.cfg.display.show_transliteration = !self.cfg.display.show_transliteration;
                save_needed = true;
            }
            CMD_TOGGLE_ACCENT => {
                self.cfg.display.use_accent_highlight = !self.cfg.display.use_accent_highlight;
                self.palette = resolve_palette(&self.cfg.display, self.win_theme);
                save_needed = true;
            }
            CMD_TOGGLE_FULLSCREEN_HIDE => {
                self.cfg.display.hide_in_fullscreen = !self.cfg.display.hide_in_fullscreen;
                save_needed = true;
            }
            CMD_TOGGLE_CLICK_THROUGH => {
                self.cfg.display.click_through = !self.cfg.display.click_through;
                if self.cfg.display.click_through {
                    self.drag_unlocked = false;
                }
                self.update_click_through_style();
                save_needed = true;
            }
            CMD_TOGGLE_BACKDROP_ALWAYS => {
                self.cfg.display.show_backdrop =
                    if self.cfg.display.show_backdrop == BackdropMode::Always {
                        BackdropMode::OnHover
                    } else {
                        BackdropMode::Always
                    };
                save_needed = true;
            }
            CMD_SOURCE_AUTO => {
                self.pinned_app_id = None;
                let _ = self.worker_tx.send(WorkerCommand::SetPinnedApp(None));
            }
            id if (CMD_SOURCE_BASE..CMD_SOURCE_BASE + 50).contains(&id) => {
                let idx = (id - CMD_SOURCE_BASE) as usize;
                if let Some(sess) = self.sessions.get(idx) {
                    let app = Some(sess.app_id.clone());
                    self.pinned_app_id = app.clone();
                    let _ = self.worker_tx.send(WorkerCommand::SetPinnedApp(app));
                }
            }
            CMD_OPEN_UNISON_SONG => {
                if let Some(url) = self
                    .lyrics_doc
                    .as_ref()
                    .and_then(|d| d.attribution.as_ref())
                    .and_then(|a| a.song_url.as_deref())
                {
                    open_url_or_path(url);
                }
            }
            CMD_OPEN_UNISON_CURATOR => {
                if let Some(url) = self
                    .lyrics_doc
                    .as_ref()
                    .and_then(|d| d.attribution.as_ref())
                    .and_then(|a| a.submitter_url.as_deref())
                {
                    open_url_or_path(url);
                }
            }
            CMD_RELOAD_CONFIG => {
                let (reloaded, _) = load_or_create_config(Some(&self.config_path));
                self.apply_config(reloaded);
            }
            CMD_OPEN_CONFIG_DIR => {
                if let Some(dir) = self.config_path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                    open_url_or_path(&dir.to_string_lossy());
                }
            }
            CMD_OPEN_LOG => {
                let log = default_log_path();
                if let Some(parent) = log.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                open_url_or_path(&log.to_string_lossy());
            }
            CMD_CLEAR_CACHE => {
                let _ = self.worker_tx.send(WorkerCommand::ClearCache);
                if let (Some(fp), Some(snap)) = (self.current_fp.clone(), self.current_snap.clone())
                {
                    let _ = self.worker_tx.send(WorkerCommand::FetchLyrics {
                        fingerprint: fp,
                        snapshot: snap,
                    });
                }
            }
            CMD_OPEN_BETTERLYRICS => {
                open_url_or_path("https://betterlyrics.boidu.dev");
            }
            CMD_EXIT => {
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
                return;
            }
            _ => {}
        }

        if save_needed {
            let _ = save_config(&self.cfg, &self.config_path);
            let _ = self
                .worker_tx
                .send(WorkerCommand::UpdateConfig(self.cfg.clone()));
            self.refresh_layout(true);
            self.render_frame(true);
        } else {
            self.refresh_layout(true);
            self.render_frame(true);
        }
    }

    fn apply_config(&mut self, new_cfg: AppConfig) {
        self.cfg = new_cfg;
        self.palette = resolve_palette(&self.cfg.display, self.win_theme);
        self.update_click_through_style();
        let _ = self
            .worker_tx
            .send(WorkerCommand::UpdateConfig(self.cfg.clone()));
        self.refresh_layout(true);
        self.render_frame(true);
    }

    fn update_click_through_style(&self) {
        unsafe {
            let cur = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let next = if self.cfg.display.click_through {
                cur | (WS_EX_TRANSPARENT.0 as isize)
            } else {
                cur & !(WS_EX_TRANSPARENT.0 as isize)
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
        }
    }
}
