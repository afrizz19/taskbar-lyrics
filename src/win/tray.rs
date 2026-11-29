use crate::config::{Alignment, AppConfig};
use crate::lyrics::Attribution;
use crate::media::PlaybackStatus;
use crate::win::smtc::SessionSummary;
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HBITMAP,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    HICON, HMENU, ICONINFO, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    SW_SHOWNORMAL, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu,
};
use windows::core::{PCWSTR, w};

pub const WM_APP_TRAY: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 10;

pub const CMD_PLAY_PAUSE: u16 = 1001;
pub const CMD_NEXT: u16 = 1002;
pub const CMD_PREV: u16 = 1003;

pub const CMD_OFFSET_MINUS_500: u16 = 1101;
pub const CMD_OFFSET_MINUS_100: u16 = 1102;
pub const CMD_OFFSET_RESET: u16 = 1103;
pub const CMD_OFFSET_PLUS_100: u16 = 1104;
pub const CMD_OFFSET_PLUS_500: u16 = 1105;

pub const CMD_ALIGN_AUTO: u16 = 1201;
pub const CMD_ALIGN_LEFT: u16 = 1202;
pub const CMD_ALIGN_RIGHT: u16 = 1203;
pub const CMD_ALIGN_CENTER: u16 = 1204;
pub const CMD_TOGGLE_DRAG_UNLOCK: u16 = 1205;

pub const CMD_TOGGLE_TWO_LINE: u16 = 1301;
pub const CMD_TOGGLE_KARAOKE: u16 = 1302;
pub const CMD_TOGGLE_TRANSLIT: u16 = 1303;
pub const CMD_TOGGLE_CLICK_THROUGH: u16 = 1304;
pub const CMD_TOGGLE_FULLSCREEN_HIDE: u16 = 1305;
pub const CMD_TOGGLE_ACCENT: u16 = 1306;
pub const CMD_TOGGLE_BACKDROP_ALWAYS: u16 = 1307;

pub const CMD_RELOAD_CONFIG: u16 = 1401;
pub const CMD_OPEN_CONFIG_DIR: u16 = 1402;
pub const CMD_CLEAR_CACHE: u16 = 1403;
pub const CMD_OPEN_BETTERLYRICS: u16 = 1404;
pub const CMD_OPEN_UNISON_SONG: u16 = 1405;
pub const CMD_OPEN_UNISON_CURATOR: u16 = 1406;
pub const CMD_OPEN_LOG: u16 = 1407;
pub const CMD_EXIT: u16 = 1499;

pub const CMD_SOURCE_AUTO: u16 = 2000;
pub const CMD_SOURCE_BASE: u16 = 2001; // 2001..2050 mapped to detected sessions

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    added: bool,
    last_tip: String,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        let hicon = create_music_tray_icon();
        let mut tray = Self {
            hwnd,
            hicon,
            added: false,
            last_tip: String::new(),
        };
        tray.add_or_readd("Taskbar Lyrics");
        tray
    }

    pub fn add_or_readd(&mut self, tip: &str) {
        let nid = self.base_nid(tip);
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        if !ok {
            // Try modify in case it already exists after explorer restart
            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
        }
        self.added = true;
        self.last_tip = tip.to_string();
    }

    pub fn update_tooltip(&mut self, tip: &str) {
        if tip == self.last_tip {
            return;
        }
        let nid = self.base_nid(tip);
        if self.added {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
        }
        self.last_tip = tip.to_string();
    }

    fn base_nid(&self, tip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: self.hicon,
            ..Default::default()
        };
        write_wide_fixed(&mut nid.szTip, tip);
        nid
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
        if !self.hicon.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

pub struct ContextMenuState<'a> {
    pub now_playing_label: &'a str,
    pub source_label: Option<&'a str>,
    pub attribution: Option<&'a Attribution>,
    pub cfg: &'a AppConfig,
    pub drag_unlocked: bool,
    pub sessions: &'a [SessionSummary],
    pub pinned_app_id: Option<&'a str>,
}

pub fn show_context_menu(hwnd: HWND, state: ContextMenuState<'_>) -> Option<u16> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;

        // Header
        let header = match state.source_label {
            Some(src) => format!("{}  [{src}]", state.now_playing_label),
            None => state.now_playing_label.to_string(),
        };
        append_str(menu, MF_STRING | MF_GRAYED, 0, &header);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

        // Transport controls
        append_str(menu, MF_STRING, CMD_PLAY_PAUSE as usize, "Play / Pause");
        append_str(menu, MF_STRING, CMD_PREV as usize, "Previous Track");
        append_str(menu, MF_STRING, CMD_NEXT as usize, "Next Track");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

        // Offset submenu
        if let Ok(offset_menu) = CreatePopupMenu() {
            append_str(
                offset_menu,
                MF_STRING,
                CMD_OFFSET_MINUS_500 as usize,
                "-500 ms (earlier)",
            );
            append_str(
                offset_menu,
                MF_STRING,
                CMD_OFFSET_MINUS_100 as usize,
                "-100 ms",
            );
            append_str(
                offset_menu,
                MF_STRING,
                CMD_OFFSET_RESET as usize,
                &format!("Reset (current: {:+} ms)", state.cfg.display.offset_ms),
            );
            append_str(
                offset_menu,
                MF_STRING,
                CMD_OFFSET_PLUS_100 as usize,
                "+100 ms",
            );
            append_str(
                offset_menu,
                MF_STRING,
                CMD_OFFSET_PLUS_500 as usize,
                "+500 ms (later)",
            );
            append_popup(menu, offset_menu, "Lyrics Sync Offset");
        }

        // Position submenu
        if let Ok(pos_menu) = CreatePopupMenu() {
            append_check(
                pos_menu,
                CMD_ALIGN_AUTO,
                "Auto (Recommended)",
                state.cfg.display.alignment == Alignment::Auto,
            );
            append_check(
                pos_menu,
                CMD_ALIGN_LEFT,
                "Left",
                state.cfg.display.alignment == Alignment::Left,
            );
            append_check(
                pos_menu,
                CMD_ALIGN_RIGHT,
                "Right (near tray)",
                state.cfg.display.alignment == Alignment::Right,
            );
            append_check(
                pos_menu,
                CMD_ALIGN_CENTER,
                "Center",
                state.cfg.display.alignment == Alignment::Center,
            );
            let _ = AppendMenuW(pos_menu, MF_SEPARATOR, 0, None);
            append_check(
                pos_menu,
                CMD_TOGGLE_DRAG_UNLOCK,
                "Unlock & Drag Position",
                state.drag_unlocked,
            );
            append_popup(menu, pos_menu, "Taskbar Position");
        }

        // Display submenu
        if let Ok(disp_menu) = CreatePopupMenu() {
            append_check(
                disp_menu,
                CMD_TOGGLE_TWO_LINE,
                "Two-Line Mode",
                state.cfg.display.two_line,
            );
            append_check(
                disp_menu,
                CMD_TOGGLE_KARAOKE,
                "Karaoke Word Highlight",
                state.cfg.display.karaoke_highlight,
            );
            append_check(
                disp_menu,
                CMD_TOGGLE_TRANSLIT,
                "Show Romanization / Transliteration",
                state.cfg.display.show_transliteration,
            );
            append_check(
                disp_menu,
                CMD_TOGGLE_ACCENT,
                "Use Windows Accent Highlight",
                state.cfg.display.use_accent_highlight,
            );
            append_check(
                disp_menu,
                CMD_TOGGLE_FULLSCREEN_HIDE,
                "Hide in Fullscreen Apps",
                state.cfg.display.hide_in_fullscreen,
            );
            append_check(
                disp_menu,
                CMD_TOGGLE_CLICK_THROUGH,
                "Click-Through Mode",
                state.cfg.display.click_through,
            );
            append_check(
                disp_menu,
                CMD_TOGGLE_BACKDROP_ALWAYS,
                "Always Show Backdrop Pill",
                state.cfg.display.show_backdrop == crate::config::BackdropMode::Always,
            );
            append_popup(menu, disp_menu, "Display Options");
        }

        // Media Source submenu
        if let Ok(src_menu) = CreatePopupMenu() {
            append_check(
                src_menu,
                CMD_SOURCE_AUTO,
                "Auto (Prefer Active Player)",
                state.pinned_app_id.is_none(),
            );
            if !state.sessions.is_empty() {
                let _ = AppendMenuW(src_menu, MF_SEPARATOR, 0, None);
            }
            for (idx, sess) in state.sessions.iter().take(40).enumerate() {
                let status_str = match sess.status {
                    PlaybackStatus::Playing => "Playing",
                    PlaybackStatus::Paused => "Paused",
                    PlaybackStatus::Stopped => "Stopped",
                };
                let label = format!("{} ({status_str})", sess.display_name);
                let checked = state
                    .pinned_app_id
                    .is_some_and(|p| p.eq_ignore_ascii_case(&sess.app_id));
                append_check(src_menu, CMD_SOURCE_BASE + idx as u16, &label, checked);
            }
            append_popup(menu, src_menu, "Media Source");
        }

        // Unison attribution links when Unison lyrics are active
        if let Some(attr) = state.attribution {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            if attr.song_url.is_some() {
                append_str(
                    menu,
                    MF_STRING,
                    CMD_OPEN_UNISON_SONG as usize,
                    "Lyrics from Unison (Open Song Page)",
                );
            }
            if let (Some(name), Some(_)) = (&attr.submitter_name, &attr.submitter_url) {
                append_str(
                    menu,
                    MF_STRING,
                    CMD_OPEN_UNISON_CURATOR as usize,
                    &format!("Submitted by {name} (Open Profile)"),
                );
            }
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        append_str(menu, MF_STRING, CMD_RELOAD_CONFIG as usize, "Reload Config");
        append_str(
            menu,
            MF_STRING,
            CMD_OPEN_CONFIG_DIR as usize,
            "Open Config Folder",
        );
        append_str(menu, MF_STRING, CMD_OPEN_LOG as usize, "Open Log File");
        append_str(
            menu,
            MF_STRING,
            CMD_CLEAR_CACHE as usize,
            "Clear Lyrics Cache",
        );
        append_str(
            menu,
            MF_STRING,
            CMD_OPEN_BETTERLYRICS as usize,
            "Powered by BetterLyrics API",
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        append_str(menu, MF_STRING, CMD_EXIT as usize, "Exit");

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        if chosen.0 > 0 {
            Some(chosen.0 as u16)
        } else {
            None
        }
    }
}

pub fn open_url_or_path(target: &str) {
    let w_target = to_wide_null(target);
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(w_target.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

unsafe fn append_str(
    menu: HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: usize,
    label: &str,
) {
    let w = to_wide_null(label);
    let _ = unsafe { AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr())) };
}

unsafe fn append_check(menu: HMENU, id: u16, label: &str, checked: bool) {
    let flag = if checked { MF_CHECKED } else { MF_UNCHECKED };
    unsafe { append_str(menu, MF_STRING | flag, id as usize, label) };
}

unsafe fn append_popup(parent: HMENU, child: HMENU, label: &str) {
    let w = to_wide_null(label);
    let _ = unsafe { AppendMenuW(parent, MF_POPUP, child.0 as usize, PCWSTR(w.as_ptr())) };
}

fn create_music_tray_icon() -> HICON {
    const SIZE: i32 = 32;
    let mut pixels = vec![0u32; (SIZE * SIZE) as usize];

    // Draw sleek rounded indigo badge with crisp white eighth-note glyph
    let cx = 15.5_f32;
    let cy = 15.5_f32;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32;
            let fy = y as f32;
            // Rounded square SDF
            let dx = (fx - cx).abs() - 10.0;
            let dy = (fy - cy).abs() - 10.0;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - 4.5;

            if dist <= 0.6 {
                let alpha = ((-dist + 0.6).clamp(0.0, 1.0) * 255.0) as u32;
                let t = (fx + fy) / 62.0;
                let r = (76.0 + t * 50.0) as u32;
                let g = (110.0 + t * 40.0) as u32;
                let b = 245u32;

                // White musical note silhouette inside
                let in_note_head = ((fx - 12.2) / 3.8).powi(2) + ((fy - 21.0) / 2.8).powi(2) <= 1.0;
                let in_stem = (14.4..=16.4).contains(&fx) && (8.5..=21.0).contains(&fy);
                let in_flag = (16.0..=22.5).contains(&fx)
                    && fy >= 8.5 + (fx - 16.0) * 0.45
                    && fy <= 11.8 + (fx - 16.0) * 0.45;

                let (pr, pg, pb) = if in_note_head || in_stem || in_flag {
                    (255u32, 255u32, 255u32)
                } else {
                    (r, g, b)
                };

                pixels[(y * SIZE + x) as usize] = (alpha << 24) | (pr << 16) | (pg << 8) | pb;
            }
        }
    }

    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbm_color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return HICON::default();
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr() as *const u8,
                bits as *mut u8,
                pixels.len() * 4,
            );
        }
        let mask_bytes = vec![0u8; ((SIZE * SIZE) / 8) as usize];
        let hbm_mask: HBITMAP =
            CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bytes.as_ptr() as *const c_void));

        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(hbm_color.into());
        let _ = DeleteObject(hbm_mask.into());
        icon
    }
}

fn write_wide_fixed(dest: &mut [u16], text: &str) {
    dest.fill(0);
    let max_len = dest.len().saturating_sub(1);
    for (i, unit) in text.encode_utf16().take(max_len).enumerate() {
        dest[i] = unit;
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
