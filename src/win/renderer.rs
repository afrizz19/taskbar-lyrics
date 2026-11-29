use crate::config::{BackdropMode, DisplayConfig};
use crate::lyrics::sync::{ActiveLineView, WordSlice};
use crate::win::taskbar::TaskbarPlacement;
use crate::win::theme::RenderPalette;
use std::ffi::c_void;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_READING_DIRECTION_LEFT_TO_RIGHT,
    DWRITE_READING_DIRECTION_RIGHT_TO_LEFT, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP,
    HDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{PCWSTR, w};
use windows_numerics::Vector2;

pub struct RenderContent<'a> {
    pub active: Option<&'a ActiveLineView>,
    pub fallback_text: Option<&'a str>,
    pub hovered: bool,
    pub dragging: bool,
}

struct SurfaceBuffer {
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Drop for SurfaceBuffer {
    fn drop(&mut self) {
        unsafe {
            if !self.hdc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    let _ = SelectObject(self.hdc, self.old_obj);
                }
                if !self.hbmp.is_invalid() {
                    let _ = DeleteObject(self.hbmp.into());
                }
                let _ = DeleteDC(self.hdc);
            }
        }
    }
}

struct CachedLayout {
    text: String,
    font_family: String,
    font_size_px: f32,
    is_rtl: bool,
    layout: IDWriteTextLayout,
    left_offset: f32,
    top_offset: f32,
    total_width: f32,
    total_height: f32,
}

pub struct TaskbarRenderer {
    _d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    surface: Option<SurfaceBuffer>,
    primary_cache: Option<CachedLayout>,
    secondary_cache: Option<CachedLayout>,
    scroll_x: f32,
    last_line_text: String,
}

impl TaskbarRenderer {
    pub fn new() -> Result<Self, String> {
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;

        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;

        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };

        let rt = unsafe { d2d_factory.CreateDCRenderTarget(&props) }
            .map_err(|e| format!("CreateDCRenderTarget failed: {e}"))?;

        unsafe {
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }

        Ok(Self {
            _d2d_factory: d2d_factory,
            dwrite_factory,
            rt,
            surface: None,
            primary_cache: None,
            secondary_cache: None,
            scroll_x: 0.0,
            last_line_text: String::new(),
        })
    }

    pub fn render_to_hwnd(
        &mut self,
        hwnd: HWND,
        placement: TaskbarPlacement,
        cfg: &DisplayConfig,
        palette: RenderPalette,
        content: RenderContent<'_>,
    ) -> Result<(), String> {
        let TaskbarPlacement {
            x,
            y,
            width,
            height,
            dpi,
            ..
        } = placement;
        if width <= 0 || height <= 0 {
            return Ok(());
        }

        self.ensure_surface(width, height)?;
        let surface = self.surface.as_ref().unwrap();
        let scale = (dpi as f32 / 96.0).max(1.0);

        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        unsafe { self.rt.BindDC(surface.hdc, &bind_rect) }
            .map_err(|e| format!("BindDC failed: {e}"))?;

        // Prepare layouts BEFORE BeginDraw
        let pad_x = 12.0 * scale;
        let inner_w = (width as f32 - pad_x * 2.0).max(20.0);

        let (primary_text, secondary_text, is_rtl, is_interlude) = match content.active {
            Some(view) => {
                let sec = if cfg.two_line {
                    view.secondary_text.as_deref()
                } else {
                    None
                };
                (view.text.as_str(), sec, view.is_rtl, view.is_interlude)
            }
            None => (content.fallback_text.unwrap_or(""), None, false, false),
        };

        if primary_text != self.last_line_text {
            self.last_line_text = primary_text.to_string();
            self.scroll_x = 0.0;
        }

        let has_secondary = secondary_text.is_some_and(|s| !s.trim().is_empty());
        let primary_font_px = if has_secondary {
            (cfg.font_size * 0.88) * scale
        } else {
            cfg.font_size * scale
        };
        let secondary_font_px = (cfg.font_size * 0.72) * scale;

        if !primary_text.is_empty() {
            Self::ensure_layout(
                &self.dwrite_factory,
                &mut self.primary_cache,
                primary_text,
                &cfg.font_family,
                primary_font_px,
                is_rtl,
                true,
            )?;
        } else {
            self.primary_cache = None;
        }

        if let Some(sec_txt) = secondary_text.filter(|s| !s.trim().is_empty()) {
            Self::ensure_layout(
                &self.dwrite_factory,
                &mut self.secondary_cache,
                sec_txt,
                &cfg.font_family,
                secondary_font_px,
                is_rtl,
                false,
            )?;
        } else {
            self.secondary_cache = None;
        }

        // Compute karaoke pixel cutoff & smooth scroll offset (all relative to 0..pc.total_width)
        let (cutoff_x, target_scroll_x) = if let (Some(view), Some(pc)) =
            (content.active, &self.primary_cache)
        {
            let cut = if cfg.karaoke_highlight && view.is_word_synced && !view.words.is_empty() {
                compute_karaoke_cutoff_x(
                    &pc.layout,
                    &view.words,
                    pc.left_offset,
                    pc.total_width,
                    view.is_rtl,
                )
            } else if cfg.karaoke_highlight && !view.is_interlude && view.line_progress > 0.0 {
                if view.is_rtl {
                    pc.total_width * (1.0 - view.line_progress)
                } else {
                    pc.total_width * view.line_progress
                }
            } else if view.is_rtl {
                0.0
            } else {
                pc.total_width
            };

            let max_scroll = (pc.total_width - inner_w).max(0.0);
            let desired_scroll = if max_scroll > 1.0 {
                if view.is_rtl {
                    (cut - inner_w * 0.45).clamp(0.0, max_scroll)
                } else {
                    (cut - inner_w * 0.55).clamp(0.0, max_scroll)
                }
            } else {
                0.0
            };
            (cut, desired_scroll)
        } else {
            (0.0, 0.0)
        };

        // Smooth camera pan toward target_scroll_x
        self.scroll_x += (target_scroll_x - self.scroll_x) * 0.18;
        if (target_scroll_x - self.scroll_x).abs() < 0.4 {
            self.scroll_x = target_scroll_x;
        }

        // Begin Direct2D draw
        unsafe {
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let show_pill = match cfg.show_backdrop {
                BackdropMode::Always => !primary_text.is_empty(),
                BackdropMode::OnHover => {
                    (content.hovered || content.dragging) && !primary_text.is_empty()
                }
                BackdropMode::Never => content.dragging && !primary_text.is_empty(),
            };

            if show_pill {
                let bg_brush = self.make_brush(palette.backdrop)?;
                let border_brush = self.make_brush(palette.backdrop_border)?;
                let radius = (8.0 * scale).min(height as f32 * 0.4);
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 1.0,
                        top: 1.0,
                        right: width as f32 - 1.0,
                        bottom: height as f32 - 1.0,
                    },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.rt.FillRoundedRectangle(&rr, &bg_brush);
                self.rt
                    .DrawRoundedRectangle(&rr, &border_brush, 1.0 * scale, None);
            }

            if let Some(pc) = &self.primary_cache {
                let active_brush = self.make_brush(if is_interlude {
                    palette.secondary_text
                } else {
                    palette.active_text
                })?;
                let inactive_brush = self.make_brush(palette.inactive_text)?;

                let content_clip = D2D_RECT_F {
                    left: pad_x,
                    top: 0.0,
                    right: width as f32 - pad_x,
                    bottom: height as f32,
                };
                self.rt
                    .PushAxisAlignedClip(&content_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

                let sec_height = self
                    .secondary_cache
                    .as_ref()
                    .map(|sc| sc.total_height)
                    .unwrap_or(0.0);
                let gap = if sec_height > 0.0 { 1.5 * scale } else { 0.0 };
                let total_block_h = pc.total_height + gap + sec_height;
                let top_y = ((height as f32 - total_block_h) * 0.5).max(1.0);

                // Horizontal placement: center if text fits, else scroll cleanly from left/right
                let draw_x = if pc.total_width <= inner_w {
                    if is_rtl {
                        width as f32 - pad_x - pc.total_width
                    } else {
                        pad_x + (inner_w - pc.total_width) * 0.5
                    }
                } else {
                    pad_x - self.scroll_x
                };

                let origin = Vector2 {
                    X: draw_x - pc.left_offset,
                    Y: top_y - pc.top_offset,
                };

                if let Some(view) = content.active {
                    if cfg.karaoke_highlight
                        && !view.is_interlude
                        && (view.is_word_synced || view.line_progress < 1.0)
                    {
                        // Pass 1: dim unsung line
                        self.rt.DrawTextLayout(
                            origin,
                            &pc.layout,
                            &inactive_brush,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );

                        // Pass 2: bright sung prefix clipped precisely at cutoff_x
                        let screen_cutoff = draw_x + cutoff_x;
                        let kara_clip = if is_rtl {
                            D2D_RECT_F {
                                left: screen_cutoff.max(pad_x),
                                top: top_y - 2.0,
                                right: width as f32 - pad_x,
                                bottom: top_y + pc.total_height + 2.0,
                            }
                        } else {
                            D2D_RECT_F {
                                left: pad_x,
                                top: top_y - 2.0,
                                right: screen_cutoff.min(width as f32 - pad_x),
                                bottom: top_y + pc.total_height + 2.0,
                            }
                        };
                        if kara_clip.right > kara_clip.left {
                            self.rt
                                .PushAxisAlignedClip(&kara_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                            self.rt.DrawTextLayout(
                                origin,
                                &pc.layout,
                                &active_brush,
                                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                            );
                            self.rt.PopAxisAlignedClip();
                        }
                    } else {
                        self.rt.DrawTextLayout(
                            origin,
                            &pc.layout,
                            &active_brush,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                } else {
                    let dim_fallback = self.make_brush(palette.secondary_text)?;
                    self.rt.DrawTextLayout(
                        origin,
                        &pc.layout,
                        &dim_fallback,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }

                // Optional second line (next line / background vocal / romanization)
                if let Some(sc) = &self.secondary_cache {
                    let sec_brush = self.make_brush(palette.secondary_text)?;
                    let sec_x = if sc.total_width <= inner_w {
                        pad_x + (inner_w - sc.total_width) * 0.5
                    } else {
                        pad_x
                    };
                    let sec_y = top_y + pc.total_height + gap;
                    self.rt.DrawTextLayout(
                        Vector2 {
                            X: sec_x - sc.left_offset,
                            Y: sec_y - sc.top_offset,
                        },
                        &sc.layout,
                        &sec_brush,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }

                self.rt.PopAxisAlignedClip();
            }

            self.rt
                .EndDraw(None, None)
                .map_err(|e| format!("Direct2D EndDraw failed: {e}"))?;
        }

        // Blit layered window atomically
        let pt_dst = POINT { x, y };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        unsafe {
            let screen_dc = GetDC(None);
            let res = UpdateLayeredWindow(
                hwnd,
                Some(screen_dc),
                Some(&pt_dst),
                Some(&size),
                Some(surface.hdc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = ReleaseDC(None, screen_dc);
            res.map_err(|e| format!("UpdateLayeredWindow failed: {e}"))?;
        }

        Ok(())
    }

    fn ensure_surface(&mut self, width: i32, height: i32) -> Result<(), String> {
        if let Some(s) = &self.surface
            && s.width == width
            && s.height == height
        {
            return Ok(());
        }
        self.surface = None;

        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let _ = ReleaseDC(None, screen_dc);
            if mem_dc.is_invalid() {
                return Err("CreateCompatibleDC failed".to_string());
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| {
                    let _ = DeleteDC(mem_dc);
                    format!("CreateDIBSection failed: {e}")
                })?;
            let old_obj = SelectObject(mem_dc, hbmp.into());

            self.surface = Some(SurfaceBuffer {
                hdc: mem_dc,
                hbmp,
                old_obj,
                width,
                height,
            });
        }
        Ok(())
    }

    fn ensure_layout(
        dwrite: &IDWriteFactory,
        cache: &mut Option<CachedLayout>,
        text: &str,
        font_family: &str,
        font_size_px: f32,
        is_rtl: bool,
        bold: bool,
    ) -> Result<(), String> {
        if let Some(existing) = cache.as_ref()
            && existing.text == text
            && existing.font_family == font_family
            && (existing.font_size_px - font_size_px).abs() < 0.05
            && existing.is_rtl == is_rtl
        {
            return Ok(());
        }

        let family_w = to_wide_null(font_family);
        let weight = if bold {
            DWRITE_FONT_WEIGHT_SEMI_BOLD
        } else {
            DWRITE_FONT_WEIGHT_NORMAL
        };

        let format: IDWriteTextFormat = unsafe {
            dwrite.CreateTextFormat(
                PCWSTR(family_w.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size_px,
                w!(""),
            )
        }
        .map_err(|e| format!("CreateTextFormat failed: {e}"))?;

        unsafe {
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let _ = format.SetReadingDirection(if is_rtl {
                DWRITE_READING_DIRECTION_RIGHT_TO_LEFT
            } else {
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
            });
        }

        let utf16: Vec<u16> = text.encode_utf16().collect();
        let max_h = (font_size_px * 2.5).max(40.0);
        let layout = unsafe { dwrite.CreateTextLayout(&utf16, &format, 10_000.0, max_h) }
            .map_err(|e| format!("CreateTextLayout failed: {e}"))?;

        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut metrics) }
            .map_err(|e| format!("GetMetrics failed: {e}"))?;

        *cache = Some(CachedLayout {
            text: text.to_string(),
            font_family: font_family.to_string(),
            font_size_px,
            is_rtl,
            layout,
            left_offset: metrics.left,
            top_offset: metrics.top,
            total_width: metrics.widthIncludingTrailingWhitespace.max(metrics.width),
            total_height: metrics.height,
        });

        Ok(())
    }

    fn make_brush(&self, rgba: (f32, f32, f32, f32)) -> Result<ID2D1SolidColorBrush, String> {
        let color = D2D1_COLOR_F {
            r: rgba.0,
            g: rgba.1,
            b: rgba.2,
            a: rgba.3,
        };
        unsafe { self.rt.CreateSolidColorBrush(&color, None) }
            .map_err(|e| format!("CreateSolidColorBrush failed: {e}"))
    }
}

fn compute_karaoke_cutoff_x(
    layout: &IDWriteTextLayout,
    words: &[WordSlice],
    left_offset: f32,
    total_width: f32,
    is_rtl: bool,
) -> f32 {
    if words.is_empty() {
        return if is_rtl { 0.0 } else { total_width };
    }

    // Find the first word not yet finished (progress < 1.0)
    for w in words {
        if w.progress >= 1.0 {
            continue;
        }
        if w.utf16_len == 0 {
            continue;
        }
        if let Some((raw_left, width)) = measure_range(layout, w.utf16_start, w.utf16_len) {
            let left = raw_left - left_offset;
            let frac = w.progress.clamp(0.0, 1.0);
            if is_rtl {
                return (left + width * (1.0 - frac)).clamp(0.0, total_width);
            } else {
                return (left + width * frac).clamp(0.0, total_width);
            }
        }
    }

    // All words completed
    if is_rtl { 0.0 } else { total_width }
}

fn measure_range(layout: &IDWriteTextLayout, start: u32, len: u32) -> Option<(f32, f32)> {
    let mut metrics = [DWRITE_HIT_TEST_METRICS::default(); 8];
    let mut actual_count: u32 = 0;
    let res = unsafe {
        layout.HitTestTextRange(start, len, 0.0, 0.0, Some(&mut metrics), &mut actual_count)
    };
    if res.is_err() || actual_count == 0 {
        return None;
    }
    let count = (actual_count as usize).min(metrics.len());
    let mut min_left = f32::MAX;
    let mut max_right = f32::MIN;
    for m in &metrics[..count] {
        min_left = min_left.min(m.left);
        max_right = max_right.max(m.left + m.width);
    }
    if min_left.is_finite() && max_right >= min_left {
        Some((min_left, max_right - min_left))
    } else {
        None
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
