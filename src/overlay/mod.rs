//! The on-screen overlay: a click-through, always-on-top layered window drawn
//! with Direct2D / DirectWrite into a DIB and pushed with `UpdateLayeredWindow`.
//!
//! The look mirrors the Steam performance overlay: a single line on a black
//! bar with square corners, flush against the screen corner.
//!
//! The overlay is a regular desktop window that sits above the game. It never
//! touches the game's swap chain, so it works with borderless / windowed games
//! and is invisible to anti-cheat. Exclusive fullscreen games draw above every
//! desktop window, so the overlay cannot appear there (use borderless mode).

pub mod layout;
pub mod monitors;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_METRICS, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR,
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

use crate::config::{Config, Corner, Orientation};
use layout::{Graph, Item, Line, Tone};

const FONT_FAMILY: windows::core::PCWSTR = w!("Segoe UI");
// All proportions below are relative to the font size.
/// Units ("GHz", "GB", "℃") and graph labels.
const SMALL_TEXT: f32 = 0.62;
/// Raises small text towards the cap height, like a superscript.
const SMALL_RAISE: f32 = 0.08;
const PADDING_X: f32 = 0.3;
const PADDING_Y: f32 = 0.04;
const SEPARATOR_GAP: f32 = 0.35;
const GRAPH_WIDTH: f32 = 7.0;
const GRAPH_LABEL_GAP: f32 = 0.15;
/// A frame slower than this fraction of the median frame rate is drawn red.
const GRAPH_SPIKE: f32 = 0.7;
/// Below this background opacity, text gets a drop shadow to stay readable.
const SHADOW_BELOW_OPACITY: f32 = 0.5;
/// Space between rows of the vertical layout, in ems.
const ROW_GAP: f32 = 0.1;

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a }
}

fn tone_color(tone: Tone) -> D2D1_COLOR_F {
    match tone {
        Tone::Value => color(0xE6E6E6, 1.0),
        Tone::Dim => color(0x9A9A9A, 1.0),
        Tone::FpsLabel => color(0xFFFFFF, 1.0),
        Tone::FpsValue => color(0x35C84F, 1.0),
        Tone::Cpu => color(0xE2D14F, 1.0),
        Tone::Gpu => color(0x2CC24B, 1.0),
        Tone::Ram => color(0xB387E6, 1.0),
    }
}

const SEPARATOR_COLOR: u32 = 0x7A7A7A;
const GRAPH_COLOR: u32 = 0x35C84F;
const GRAPH_SPIKE_COLOR: u32 = 0xE0453C;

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

/// Text formats for one font size: [regular, bold, small].
struct Fonts {
    size: f32,
    regular: IDWriteTextFormat,
    bold: IDWriteTextFormat,
    small: IDWriteTextFormat,
}

/// An item with its measured width, ready to draw.
enum Measured<'a> {
    Text { layout: IDWriteTextLayout, tone: Tone, small: bool },
    Separator,
    Graph { graph: &'a Graph, top: Option<IDWriteTextLayout>, bottom: Option<IDWriteTextLayout> },
}

pub struct Overlay {
    hwnd: HWND,
    target: ID2D1DCRenderTarget,
    dwrite: IDWriteFactory,
    fonts: Option<Fonts>,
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

            Ok(Self { hwnd, target, dwrite, fonts: None, surface: None, visible: false })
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

    /// Draws `line` in a corner of the configured monitor, or of the one
    /// that contains `anchor_hwnd` when following the focused window.
    pub fn show(&mut self, line: &Line, config: &Config, anchor_hwnd: isize) -> Result<()> {
        if line.is_empty() {
            self.hide();
            return Ok(());
        }

        let pinned = config.monitor.as_deref().and_then(monitors::find).map(|m| m.handle);
        // SAFETY: MonitorFromWindow accepts any (even stale) window handle.
        let handle =
            pinned.unwrap_or_else(|| unsafe { MonitorFromWindow(HWND(anchor_hwnd as _), MONITOR_DEFAULTTOPRIMARY) });
        let (monitor, scale) = monitor_area(handle);
        let size = (config.font_size * scale).round();
        self.ensure_fonts(size)?;
        let fonts = self.fonts.as_ref().expect("fonts were just created");

        let line_height = self.measure(&fonts.regular, "0")?.height.ceil();
        let small_height = self.measure(&fonts.small, "0")?.height;

        // Measure every item first to size the window.
        let mut items: Vec<(Measured, f32)> = Vec::with_capacity(line.len());
        for item in line {
            let measured = match item {
                Item::Text { text, tone, bold, small } => {
                    let format = match (*small, *bold) {
                        (true, _) => &fonts.small,
                        (false, true) => &fonts.bold,
                        (false, false) => &fonts.regular,
                    };
                    let layout = self.text_layout(format, text)?;
                    let width = metrics(&layout)?.widthIncludingTrailingWhitespace;
                    (Measured::Text { layout, tone: *tone, small: *small }, width)
                }
                Item::Separator => (Measured::Separator, (2.0 * SEPARATOR_GAP * size + scale).round()),
                Item::Graph(graph) => {
                    let label = |v: f32| self.text_layout(&fonts.small, &format!("{:.0}", v.round()));
                    let has_data = graph.points.len() >= 2;
                    let top = if has_data { Some(label(graph.max())?) } else { None };
                    let bottom = if has_data { Some(label(graph.min())?) } else { None };
                    // Reserve room for three-digit labels so the width stays stable.
                    let label_width = metrics(&label(888.0)?)?.widthIncludingTrailingWhitespace;
                    let width = (GRAPH_WIDTH + GRAPH_LABEL_GAP) * size + label_width;
                    (Measured::Graph { graph, top, bottom }, width.round())
                }
            };
            items.push(measured);
        }

        let pad_x = (PADDING_X * size).round();
        let pad_y = (PADDING_Y * size).round();
        let vertical = config.orientation == Orientation::Vertical;
        let shape: Vec<(bool, f32)> = items.iter().map(|(m, w)| (matches!(m, Measured::Separator), *w)).collect();
        let placement = place(&shape, vertical);
        let row_height = line_height + if vertical { (ROW_GAP * size).round() } else { 0.0 };
        let width = (placement.width + 2.0 * pad_x).ceil() as i32;
        let height = (placement.rows as f32 * row_height - (row_height - line_height) + 2.0 * pad_y) as i32;
        self.ensure_surface(width, height)?;
        let surface = self.surface.as_ref().expect("surface was just created");

        // SAFETY: the render target is bound to our own DIB for the duration of the draw.
        unsafe {
            let bounds = RECT { left: 0, top: 0, right: width, bottom: height };
            self.target.BindDC(surface.dc, &bounds)?;
            self.target.BeginDraw();
            self.target.Clear(Some(&color(0, 0.0)));

            let background = self.target.CreateSolidColorBrush(&color(0x000000, config.background_opacity), None)?;
            let full = D2D_RECT_F { left: 0.0, top: 0.0, right: width as f32, bottom: height as f32 };
            self.target.FillRectangle(&full, &background);

            let shadow = (config.background_opacity < SHADOW_BELOW_OPACITY)
                .then(|| self.target.CreateSolidColorBrush(&color(0x000000, 0.85), None))
                .transpose()?;
            let draw_text = |layout: &IDWriteTextLayout, x: f32, y: f32, tone: Tone| -> Result<()> {
                if let Some(shadow) = &shadow {
                    let offset = scale.max(1.0).round();
                    let at = Vector2 { x: (x + offset).round(), y: (y + offset).round() };
                    self.target.DrawTextLayout(at, layout, shadow, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                let brush = self.target.CreateSolidColorBrush(&tone_color(tone), None)?;
                self.target.DrawTextLayout(
                    Vector2 { x: x.round(), y: y.round() },
                    layout,
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
                Ok(())
            };

            for ((item, _), spot) in items.iter().zip(&placement.spots) {
                let Some((x, row)) = *spot else { continue };
                let x = pad_x + x;
                let top = pad_y + row as f32 * row_height;
                match item {
                    Measured::Text { layout, tone, small } => {
                        let y = if *small { top + SMALL_RAISE * size } else { top };
                        draw_text(layout, x, y, *tone)?;
                    }
                    Measured::Separator => {
                        let brush = self.target.CreateSolidColorBrush(&color(SEPARATOR_COLOR, 1.0), None)?;
                        let left = (x + SEPARATOR_GAP * size).round();
                        let bar = D2D_RECT_F {
                            left,
                            top: top + (line_height * 0.18).round(),
                            right: left + scale.max(1.0).round(),
                            bottom: top + (line_height * 0.82).round(),
                        };
                        self.target.FillRectangle(&bar, &brush);
                    }
                    Measured::Graph { graph, top: max_label, bottom: min_label } => {
                        let plot = D2D_RECT_F {
                            left: x,
                            top: top + (line_height * 0.15).round(),
                            right: x + (GRAPH_WIDTH * size).round(),
                            bottom: top + (line_height * 0.85).round(),
                        };
                        self.draw_graph(graph, plot, scale)?;
                        let label_x = plot.right + GRAPH_LABEL_GAP * size;
                        if let Some(label) = max_label {
                            draw_text(label, label_x, top, Tone::FpsValue)?;
                        }
                        if let Some(label) = min_label {
                            draw_text(label, label_x, top + line_height - small_height, Tone::FpsValue)?;
                        }
                    }
                }
            }
            self.target.EndDraw(None, None)?;
        }

        // Flush against the screen corner, like the Steam overlay.
        let position = match config.corner {
            Corner::TopLeft => POINT { x: monitor.left, y: monitor.top },
            Corner::TopRight => POINT { x: monitor.right - width, y: monitor.top },
            Corner::BottomLeft => POINT { x: monitor.left, y: monitor.bottom - height },
            Corner::BottomRight => POINT { x: monitor.right - width, y: monitor.bottom - height },
        };
        self.present(position, SIZE { cx: width, cy: height })
    }

    /// Frame-rate line: each column is the slowest frame in its bucket, so
    /// stutters stay visible; frames well below the median are drawn red.
    fn draw_graph(&self, graph: &Graph, plot: D2D_RECT_F, scale: f32) -> Result<()> {
        let columns = ((plot.right - plot.left) / (1.5 * scale.max(1.0))) as usize;
        let points = bucket_min(&graph.points, columns.max(2));
        if points.len() < 2 {
            return Ok(());
        }
        let mut sorted = graph.points.clone();
        sorted.sort_by(f32::total_cmp);
        let spike_below = sorted[sorted.len() / 2] * GRAPH_SPIKE;
        let range = graph.max().max(1.0);

        let step = (plot.right - plot.left) / (points.len() - 1) as f32;
        let at = |i: usize, v: f32| Vector2 {
            x: plot.left + i as f32 * step,
            y: plot.bottom - (v / range).clamp(0.0, 1.0) * (plot.bottom - plot.top),
        };
        // SAFETY: called between BeginDraw and EndDraw on our render target.
        unsafe {
            let normal = self.target.CreateSolidColorBrush(&color(GRAPH_COLOR, 1.0), None)?;
            let spike = self.target.CreateSolidColorBrush(&color(GRAPH_SPIKE_COLOR, 1.0), None)?;
            for (i, pair) in points.windows(2).enumerate() {
                let brush = if pair[0] < spike_below || pair[1] < spike_below { &spike } else { &normal };
                self.target.DrawLine(
                    at(i, pair[0]),
                    at(i + 1, pair[1]),
                    brush,
                    scale.max(1.0),
                    None::<&ID2D1StrokeStyle>,
                );
            }
        }
        Ok(())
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

    fn text_layout(&self, format: &IDWriteTextFormat, text: &str) -> Result<IDWriteTextLayout> {
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: valid factory and text format.
        unsafe { self.dwrite.CreateTextLayout(&text, format, 10_000.0, 10_000.0) }
    }

    fn measure(&self, format: &IDWriteTextFormat, text: &str) -> Result<DWRITE_TEXT_METRICS> {
        metrics(&self.text_layout(format, text)?)
    }

    fn ensure_fonts(&mut self, size: f32) -> Result<()> {
        if self.fonts.as_ref().is_some_and(|f| (f.size - size).abs() < 0.01) {
            return Ok(());
        }
        let create = |weight, size| {
            // SAFETY: valid factory; static font family and locale strings.
            unsafe {
                self.dwrite.CreateTextFormat(
                    FONT_FAMILY,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )
            }
        };
        self.fonts = Some(Fonts {
            size,
            regular: create(DWRITE_FONT_WEIGHT_NORMAL, size)?,
            bold: create(DWRITE_FONT_WEIGHT_BOLD, size)?,
            small: create(DWRITE_FONT_WEIGHT_NORMAL, (size * SMALL_TEXT).round())?,
        });
        Ok(())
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

fn metrics(layout: &IDWriteTextLayout) -> Result<DWRITE_TEXT_METRICS> {
    let mut m = DWRITE_TEXT_METRICS::default();
    // SAFETY: out-pointer to a stack value.
    unsafe { layout.GetMetrics(&mut m) }?;
    Ok(m)
}

/// Splits `points` into at most `buckets` groups and keeps each group's minimum.
fn bucket_min(points: &[f32], buckets: usize) -> Vec<f32> {
    if points.len() <= buckets {
        return points.to_vec();
    }
    (0..buckets)
        .map(|b| {
            let start = b * points.len() / buckets;
            let end = ((b + 1) * points.len() / buckets).max(start + 1);
            points[start..end].iter().copied().fold(f32::MAX, f32::min)
        })
        .collect()
}

/// Item positions: `(x, row)` per item, `None` for items not drawn.
#[derive(Debug, PartialEq)]
struct Placement {
    spots: Vec<Option<(f32, usize)>>,
    /// Widest row.
    width: f32,
    rows: usize,
}

/// Lays items out left to right. Vertically, every separator starts a new
/// row instead of being drawn, so each group gets its own line.
fn place(items: &[(bool, f32)], vertical: bool) -> Placement {
    let mut spots = Vec::with_capacity(items.len());
    let (mut x, mut row, mut width) = (0.0f32, 0usize, 0.0f32);
    for &(separator, item_width) in items {
        if separator && vertical {
            spots.push(None);
            row += 1;
            x = 0.0;
            continue;
        }
        spots.push(Some((x, row)));
        x += item_width;
        width = width.max(x);
    }
    Placement { spots, width, rows: row + 1 }
}

/// Full monitor rectangle (games cover the taskbar) and DPI scale of `monitor`.
fn monitor_area(monitor: HMONITOR) -> (RECT, f32) {
    // SAFETY: monitor queries with out-pointers to stack values.
    unsafe {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        (info.rcMonitor, dpi_x as f32 / 96.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_placement_keeps_one_row() {
        let p = place(&[(false, 10.0), (true, 4.0), (false, 6.0)], false);
        assert_eq!(
            p,
            Placement { spots: vec![Some((0.0, 0)), Some((10.0, 0)), Some((14.0, 0))], width: 20.0, rows: 1 }
        );
    }

    #[test]
    fn vertical_placement_puts_groups_on_rows() {
        let p = place(&[(false, 10.0), (false, 5.0), (true, 4.0), (false, 6.0)], true);
        assert_eq!(
            p,
            Placement { spots: vec![Some((0.0, 0)), Some((10.0, 0)), None, Some((0.0, 1))], width: 15.0, rows: 2 }
        );
    }

    #[test]
    fn buckets_keep_the_worst_frame() {
        assert_eq!(bucket_min(&[60.0, 10.0, 60.0, 60.0], 2), vec![10.0, 60.0]);
        assert_eq!(bucket_min(&[1.0, 2.0], 5), vec![1.0, 2.0]);
    }
}
