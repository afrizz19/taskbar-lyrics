use crate::config::{Alignment, DisplayConfig};
use crate::win::theme::WindowsThemeInfo;
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_TOP, ABM_GETSTATE, ABM_GETTASKBARPOS, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindowRect, IsIconic,
    IsWindowVisible,
};
use windows::core::w;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskbarPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub visible: bool,
    pub taskbar_hwnd: isize,
}

pub fn compute_taskbar_placement(
    cfg: &DisplayConfig,
    win_theme: WindowsThemeInfo,
    hide_in_fullscreen: bool,
) -> Option<TaskbarPlacement> {
    let taskbar_hwnd = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.ok()?;
    if taskbar_hwnd.is_invalid() || !unsafe { IsWindowVisible(taskbar_hwnd) }.as_bool() {
        return None;
    }

    let mut tb_rect = RECT::default();
    if unsafe { GetWindowRect(taskbar_hwnd, &mut tb_rect) }.is_err() {
        return None;
    }

    let tb_w = tb_rect.right - tb_rect.left;
    let tb_h = tb_rect.bottom - tb_rect.top;
    if tb_w <= 20 || tb_h <= 12 {
        return None;
    }

    let dpi = unsafe { GetDpiForWindow(taskbar_hwnd) }.max(96);
    let scale = dpi as f32 / 96.0;

    // Check auto-hide taskbar state
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: taskbar_hwnd,
        ..Default::default()
    };
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
    let mut pos_abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: taskbar_hwnd,
        ..Default::default()
    };
    let has_pos = unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut pos_abd) } != 0;

    let mut mon_info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromWindow(taskbar_hwnd, MONITOR_DEFAULTTONEAREST) };
    let has_mon = unsafe { GetMonitorInfoW(hmon, &mut mon_info) }.as_bool();

    if (state & ABS_AUTOHIDE as usize) != 0 && has_mon {
        // When auto-hide taskbar is retracted, almost none of it sits inside the monitor rect.
        let mon = mon_info.rcMonitor;
        let visible_h = (tb_rect.bottom.min(mon.bottom) - tb_rect.top.max(mon.top)).max(0);
        if visible_h < (16.0 * scale) as i32 {
            return Some(TaskbarPlacement {
                x: tb_rect.left,
                y: tb_rect.top,
                width: 0,
                height: 0,
                dpi,
                visible: false,
                taskbar_hwnd: taskbar_hwnd.0 as isize,
            });
        }
    }

    // Only overlay horizontally oriented taskbars cleanly (top or bottom).
    let is_horizontal = if has_pos {
        pos_abd.uEdge == ABE_BOTTOM || pos_abd.uEdge == ABE_TOP
    } else {
        tb_w >= tb_h
    };
    if !is_horizontal {
        return Some(TaskbarPlacement {
            x: tb_rect.left,
            y: tb_rect.top,
            width: 0,
            height: 0,
            dpi,
            visible: false,
            taskbar_hwnd: taskbar_hwnd.0 as isize,
        });
    }

    if hide_in_fullscreen
        && is_fullscreen_app_on_monitor(taskbar_hwnd, has_mon.then_some(mon_info.rcMonitor))
    {
        return Some(TaskbarPlacement {
            x: tb_rect.left,
            y: tb_rect.top,
            width: 0,
            height: 0,
            dpi,
            visible: false,
            taskbar_hwnd: taskbar_hwnd.0 as isize,
        });
    }

    let tray_rect = find_child_rect(taskbar_hwnd, w!("TrayNotifyWnd"))
        .filter(|r| r.left > tb_rect.left + tb_w / 2 && (r.right - r.left) < tb_w / 2);
    let rebar_rect = find_child_rect(taskbar_hwnd, w!("ReBarWindow32"));

    let margin = (cfg.margin_x as f32 * scale).round() as i32;
    let pref_w = (cfg.max_width as f32 * scale).round() as i32;
    let min_w = (cfg.min_width as f32 * scale).round() as i32;
    let vertical_pad = (4.0 * scale).round() as i32;
    let height = (tb_h - vertical_pad * 2).max((24.0 * scale).round() as i32);
    let y = tb_rect.top + (tb_h - height) / 2;

    let tray_left = tray_rect
        .map(|r| r.left)
        .unwrap_or_else(|| tb_rect.right - (240.0 * scale).round() as i32);

    let effective_align = match cfg.alignment {
        Alignment::Auto => Alignment::Right,
        other => other,
    };

    let (x, width, final_y) = match effective_align {
        Alignment::Custom => {
            let w = pref_w.min(tb_w - margin * 2).max(min_w);
            let cx = if cfg.custom_x == 0 && cfg.custom_y == 0 {
                (tray_left - w - margin).max(tb_rect.left + margin)
            } else {
                cfg.custom_x
            };
            let cy = if cfg.custom_x == 0 && cfg.custom_y == 0 {
                y
            } else {
                cfg.custom_y
            };
            (cx, w, cy)
        }
        Alignment::Left => {
            let left_safe = if win_theme.taskbar_centered {
                let widgets_offset = if win_theme.widgets_enabled {
                    (172.0 * scale).round() as i32
                } else {
                    margin
                };
                tb_rect.left + widgets_offset
            } else {
                let start_clearance = rebar_rect
                    .map(|r| r.left + (48.0 * scale).round() as i32)
                    .unwrap_or(tb_rect.left + (120.0 * scale).round() as i32);
                start_clearance.min(tb_rect.left + tb_w / 3)
            };
            let right_limit = if win_theme.taskbar_centered {
                tb_rect.left + (tb_w as f32 * 0.36) as i32
            } else {
                tray_left - margin
            };
            let avail = (right_limit - left_safe).max(min_w);
            let w = pref_w.min(avail).max(min_w.min(avail));
            (left_safe, w, y)
        }
        Alignment::Center => {
            let w = pref_w.min((tray_left - tb_rect.left - margin * 2).max(min_w));
            let cx = tb_rect.left + (tb_w - w) / 2;
            (cx, w, y)
        }
        Alignment::Right | Alignment::Auto => {
            let right_edge = tray_left - margin;
            let left_bound = if win_theme.taskbar_centered {
                (tb_rect.left + (tb_w as f32 * 0.62) as i32).min(right_edge - min_w)
            } else {
                tb_rect.left + (tb_w as f32 * 0.45) as i32
            };
            let avail = (right_edge - left_bound).max(min_w);
            let w = pref_w.min(avail);
            let rx = (right_edge - w).max(tb_rect.left + margin);
            (rx, w, y)
        }
    };

    Some(TaskbarPlacement {
        x,
        y: final_y,
        width: width.max(80),
        height,
        dpi,
        visible: true,
        taskbar_hwnd: taskbar_hwnd.0 as isize,
    })
}

fn find_child_rect(parent: HWND, class: windows::core::PCWSTR) -> Option<RECT> {
    let child = unsafe { FindWindowExW(Some(parent), None, class, None) }.ok()?;
    if child.is_invalid() {
        return None;
    }
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(child, &mut rc) }.is_ok() && (rc.right - rc.left) > 0 {
        Some(rc)
    } else {
        None
    }
}

fn is_fullscreen_app_on_monitor(taskbar_hwnd: HWND, mon_rect: Option<RECT>) -> bool {
    let Some(mon) = mon_rect else {
        return false;
    };
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid()
        || fg == taskbar_hwnd
        || !unsafe { IsWindowVisible(fg) }.as_bool()
        || unsafe { IsIconic(fg) }.as_bool()
    {
        return false;
    }

    let mut cls_buf = [0u16; 128];
    let len = unsafe { GetClassNameW(fg, &mut cls_buf) };
    if len > 0 {
        let cls = String::from_utf16_lossy(&cls_buf[..len as usize]);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "NotifyIconOverflowWindow"
                | "TopLevelWindowForOverflowXamlIsland"
        ) {
            return false;
        }
    }

    // Must be on the same monitor as the taskbar
    let fg_mon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
    let tb_mon = unsafe { MonitorFromWindow(taskbar_hwnd, MONITOR_DEFAULTTONEAREST) };
    if fg_mon != tb_mon {
        return false;
    }

    let mut fg_rect = RECT::default();
    let got_dwm = unsafe {
        DwmGetWindowAttribute(
            fg,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut fg_rect as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if !got_dwm && unsafe { GetWindowRect(fg, &mut fg_rect) }.is_err() {
        return false;
    }

    fg_rect.left <= mon.left
        && fg_rect.top <= mon.top
        && fg_rect.right >= mon.right
        && fg_rect.bottom >= mon.bottom
}
