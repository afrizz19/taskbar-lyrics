use crate::config::{DisplayConfig, ThemeMode, parse_hex_color};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::w;

#[derive(Debug, Clone, Copy)]
pub struct WindowsThemeInfo {
    pub taskbar_is_light: bool,
    pub accent_rgba: (f32, f32, f32, f32),
    pub taskbar_centered: bool,
    pub widgets_enabled: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct RenderPalette {
    pub active_text: (f32, f32, f32, f32),
    pub inactive_text: (f32, f32, f32, f32),
    pub secondary_text: (f32, f32, f32, f32),
    pub backdrop: (f32, f32, f32, f32),
    pub backdrop_border: (f32, f32, f32, f32),
}

pub fn query_windows_theme() -> WindowsThemeInfo {
    let light_val = read_hkcu_dword(
        w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
        w!("SystemUsesLightTheme"),
    )
    .unwrap_or(0);

    let accent_abgr = read_hkcu_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"))
        .unwrap_or(0xFF_D4_78_00); // default Windows blue (#0078D4 in ABGR)

    let taskbar_al = read_hkcu_dword(
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
        w!("TaskbarAl"),
    )
    .unwrap_or(1); // Win11 defaults to centered (1)

    let taskbar_da = read_hkcu_dword(
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
        w!("TaskbarDa"),
    )
    .unwrap_or(0);

    let r = (accent_abgr & 0xFF) as f32 / 255.0;
    let g = ((accent_abgr >> 8) & 0xFF) as f32 / 255.0;
    let b = ((accent_abgr >> 16) & 0xFF) as f32 / 255.0;

    WindowsThemeInfo {
        taskbar_is_light: light_val != 0,
        accent_rgba: (r, g, b, 1.0),
        taskbar_centered: taskbar_al != 0,
        widgets_enabled: taskbar_da != 0,
    }
}

pub fn resolve_palette(cfg: &DisplayConfig, win_theme: WindowsThemeInfo) -> RenderPalette {
    let is_light = match cfg.theme {
        ThemeMode::Auto => win_theme.taskbar_is_light,
        ThemeMode::Dark => false,
        ThemeMode::Light => true,
    };

    let (mut active, mut inactive, secondary, backdrop, border) = if is_light {
        (
            (0.07, 0.07, 0.09, 1.0),
            (0.10, 0.10, 0.12, 0.42),
            (0.12, 0.12, 0.14, 0.68),
            (0.95, 0.96, 0.98, 0.78),
            (0.0, 0.0, 0.0, 0.10),
        )
    } else {
        (
            (1.0, 1.0, 1.0, 1.0),
            (1.0, 1.0, 1.0, 0.46),
            (0.88, 0.90, 0.96, 0.72),
            (0.12, 0.12, 0.15, 0.72),
            (1.0, 1.0, 1.0, 0.12),
        )
    };

    if cfg.use_accent_highlight {
        // Lighten accent slightly on dark taskbar for strong contrast
        let (r, g, b, _) = win_theme.accent_rgba;
        active = if is_light {
            (r * 0.75, g * 0.75, b * 0.75, 1.0)
        } else {
            (
                (r * 0.65 + 0.35).min(1.0),
                (g * 0.65 + 0.35).min(1.0),
                (b * 0.65 + 0.35).min(1.0),
                1.0,
            )
        };
    }

    if let Some(custom_active) = cfg.active_color.as_deref().and_then(parse_hex_color) {
        active = custom_active;
    }
    if let Some(custom_inactive) = cfg.inactive_color.as_deref().and_then(parse_hex_color) {
        inactive = custom_inactive;
    }

    RenderPalette {
        active_text: active,
        inactive_text: inactive,
        secondary_text: secondary,
        backdrop,
        backdrop_border: border,
    }
}

fn read_hkcu_dword(subkey: windows::core::PCWSTR, value: windows::core::PCWSTR) -> Option<u32> {
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut std::ffi::c_void),
            Some(&mut size),
        )
    };
    if status.is_ok() { Some(data) } else { None }
}
