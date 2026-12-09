//! The on-screen overlay: a click-through, always-on-top layered window drawn
//! with Direct2D / DirectWrite into a DIB and pushed with `UpdateLayeredWindow`.
//!
//! The overlay is a regular desktop window that sits above the game. It never
//! touches the game's swap chain, so it works with borderless / windowed games
//! and is invisible to anti-cheat. Exclusive fullscreen games draw above every
//! desktop window, so the overlay cannot appear there (use borderless mode).

pub mod layout;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_TEXT_METRICS, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, SelectObject,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HTTRANSPARENT, HWND_TOPMOST, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Result, w};
use windows_numerics::Vector2;

use crate::config::{Config, Corner};
use layout::{Line, Tone};

const FONT_FAMILY: windows::core::PCWSTR = w!("Segoe UI");
/// Padding and screen margin in DIPs (scaled by monitor DPI).
const PADDING: f32 = 6.0;
const MARGIN: f32 = 8.0;
const CORNER_RADIUS: f32 = 4.0;

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a }
}

fn tone_color(tone: Tone) -> D2D1_COLOR_F {
    match tone {
        Tone::Value => color(0xF2F2F2, 1.0),
        Tone::Dim => color(0xA0A4AA, 1.0),
        Tone::Fps => color(0x5BE37D, 1.0),
        Tone::Cpu => color(0xE5D36A, 1.0),
        Tone::Gpu => color(0x3CCB5A, 1.0),
        Tone::Ram => color(0xB58CE0, 1.0),
    }
}

extern "system" fn overlay_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        // Belt and braces on top of WS_EX_TRANSPARENT: never take mouse input.
        return LRESULT(HTTRANSPARENT as isize);
    }
    // SAFETY: forwarding the unmodified message to the default handler.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 32-bit premultiplied BGRA bitmap selected into a memory DC.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: GDI objects are owned by the returned Surface and released in Drop.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            let previous = SelectObject(dc, bitmap.into());
            Ok(Self { dc, bitmap, previous, width, height })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: restores the original bitmap before deleting the objects we created.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Overlay {
    hwnd: HWND,
    target: ID2D1DCRenderTarget,
    dwrite: IDWriteFactory,
    format: Option<(f32, IDWriteTextFormat)>,
    surface: Option<Surface>,
    visible: bool,
}

impl Overlay {
    pub fn new(instance: HINSTANCE) -> Result<Self> {
        // SAFETY: standard window class registration and creation; the class
        // name is static and the window is destroyed in Drop.
        unsafe {
            let class = w!("larp-hud-overlay");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(overlay_wndproc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("larp-hud overlay"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            )?;

            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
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
            let target = factory.CreateDCRenderTarget(&props)?;
            // ClearType needs an opaque background; grayscale works with per-pixel alpha.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            Ok(Self { hwnd, target, dwrite, format: None, surface: None, visible: false })
        }
    }

    /// Hides the overlay from screenshots, recordings and streams.
    pub fn set_hidden_from_capture(&self, hidden: bool) {
        let affinity = if hidden { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
        // SAFETY: our own window handle.
        let _ = unsafe { SetWindowDisplayAffinity(self.hwnd, affinity) };
    }

    pub fn hide(&mut self) {
        if self.visible {
            // SAFETY: our own window handle.
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.visible = false;
        }
    }

    /// Draws `lines` on the monitor that contains `anchor_hwnd`.
    pub fn show(&mut self, lines: &[Line], config: &Config, anchor_hwnd: isize) -> Result<()> {
        if lines.is_empty() {
            self.hide();
            return Ok(());
        }

        let (work, scale) = monitor_area(HWND(anchor_hwnd as _));
        let format = self.text_format(config.font_size * scale)?;

        // Measure every span first to size the window.
        let mut measured: Vec<Vec<(IDWriteTextLayout, f32, Tone)>> = Vec::with_capacity(lines.len());
        let mut line_heights = Vec::with_capacity(lines.len());
        let mut max_width = 0f32;
        for line in lines {
            let mut spans = Vec::with_capacity(line.len());
            let (mut width, mut height) = (0f32, 0f32);
            for span in line {
                let text: Vec<u16> = span.text.encode_utf16().collect();
                // SAFETY: valid factory and text format.
                let layout = unsafe { self.dwrite.CreateTextLayout(&text, &format, 10_000.0, 10_000.0) }?;
                let mut m = DWRITE_TEXT_METRICS::default();
                // SAFETY: out-pointer to a stack value.
                unsafe { layout.GetMetrics(&mut m) }?;
                width += m.widthIncludingTrailingWhitespace;
                height = height.max(m.height);
                spans.push((layout, m.widthIncludingTrailingWhitespace, span.tone));
            }
            max_width = max_width.max(width);
            line_heights.push(height);
            measured.push(spans);
        }

        let pad = (PADDING * scale).round();
        let width = (max_width + 2.0 * pad).ceil() as i32;
        let height = (line_heights.iter().sum::<f32>() + 2.0 * pad).ceil() as i32;
        self.ensure_surface(width, height)?;
        let surface = self.surface.as_ref().expect("surface was just created");

        // SAFETY: the render target is bound to our own DIB for the duration of the draw.
        unsafe {
            let bounds = RECT { left: 0, top: 0, right: width, bottom: height };
            self.target.BindDC(surface.dc, &bounds)?;
            self.target.BeginDraw();
            self.target.Clear(Some(&color(0, 0.0)));

            let background = self.target.CreateSolidColorBrush(&color(0x000000, config.background_opacity), None)?;
            let radius = CORNER_RADIUS * scale;
            let rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 0.0, top: 0.0, right: width as f32, bottom: height as f32 },
                radiusX: radius,
                radiusY: radius,
            };
            self.target.FillRoundedRectangle(&rect, &background);

            let shadow = self.target.CreateSolidColorBrush(&color(0x000000, 0.85), None)?;
            let offset = scale.max(1.0).round();
            let mut y = pad;
            for (spans, line_height) in measured.iter().zip(&line_heights) {
                let mut x = pad;
                for (layout, span_width, tone) in spans {
                    let brush = self.target.CreateSolidColorBrush(&tone_color(*tone), None)?;
                    let at = |dx: f32| Vector2 { x: (x + dx).round(), y: (y + dx).round() };
                    // A 1px drop shadow keeps text readable over bright scenes.
                    self.target.DrawTextLayout(at(offset), layout, &shadow, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    self.target.DrawTextLayout(at(0.0), layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    x += span_width;
                }
                y += line_height;
            }
            self.target.EndDraw(None, None)?;
        }

        let margin = (MARGIN * scale).round() as i32;
        let position = match config.corner {
            Corner::TopLeft => POINT { x: work.left + margin, y: work.top + margin },
            Corner::TopRight => POINT { x: work.right - margin - width, y: work.top + margin },
            Corner::BottomLeft => POINT { x: work.left + margin, y: work.bottom - margin - height },
            Corner::BottomRight => POINT { x: work.right - margin - width, y: work.bottom - margin - height },
        };
        self.present(position, SIZE { cx: width, cy: height })
    }

    fn present(&mut self, position: POINT, size: SIZE) -> Result<()> {
        let surface = self.surface.as_ref().expect("surface exists after drawing");
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: our window and DIB; all pointers reference stack values.
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&position),
                Some(&size),
                Some(surface.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
            if !self.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.visible = true;
            }
            // Games sometimes push themselves to the top; re-assert our z-order.
            SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)?;
        }
        Ok(())
    }

    fn text_format(&mut self, size: f32) -> Result<IDWriteTextFormat> {
        if let Some((cached, format)) = &self.format
            && (*cached - size).abs() < 0.01
        {
            return Ok(format.clone());
        }
        // SAFETY: valid factory; static font family and locale strings.
        let format = unsafe {
            self.dwrite.CreateTextFormat(
                FONT_FAMILY,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )
        }?;
        self.format = Some((size, format.clone()));
        Ok(format)
    }

    fn ensure_surface(&mut self, width: i32, height: i32) -> Result<()> {
        let fits = self.surface.as_ref().is_some_and(|s| s.width >= width && s.height >= height);
        if !fits {
            // Grow with some slack to avoid reallocating on every small change.
            self.surface = Some(Surface::new(width + 64, height + 16)?);
        }
        Ok(())
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: our own window, destroyed once.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// Full monitor rectangle (games cover the taskbar) and DPI scale for the
/// monitor containing `hwnd` (primary monitor if none).
fn monitor_area(hwnd: HWND) -> (RECT, f32) {
    // SAFETY: monitor queries with out-pointers to stack values.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        (info.rcMonitor, dpi_x as f32 / 96.0)
    }
}
