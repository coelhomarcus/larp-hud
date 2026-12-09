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
//!
//! Design: every distance is a multiple of the font size (an "em"), so all
//! sizes look the same, only bigger. Rows are aligned on the *ink* of the
//! digits (cap height to baseline) rather than on the font's line box, which
//! centers the numbers optically in the bar; graphs and separators share the
//! same vertical extent.

pub mod layout;
pub mod monitors;
#[cfg(debug_assertions)]
pub mod preview;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_METRICS, DWriteCreateFactory,
    IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat, IDWriteTextLayout,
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
use windows::core::{BOOL, Result, w};
use windows_numerics::Vector2;

use crate::config::{Config, Corner, Orientation};
use layout::{Field, Graph, Line, Tone};

const FONT_FAMILY: windows::core::PCWSTR = w!("Segoe UI");

// The spacing scale. All values are in ems (multiples of the font size).
/// Units ("GHz", "GB", "℃") and graph labels, relative to the main text.
const SMALL_TEXT: f32 = 0.62;
/// Left / right edge of the bar to the content.
const PADDING_X: f32 = 0.5;
/// Top / bottom edge of the bar to the ink of the digits.
const PADDING_Y: f32 = 0.42;
/// Label ("CPU") to its first value.
const LABEL_GAP: f32 = 0.3;
/// Between two values of a group ("27%" and "62℃").
const FIELD_GAP: f32 = 0.42;
/// Number to its unit ("4.18" and "GHz").
const UNIT_GAP: f32 = 0.05;
/// Content to a separator bar, on each side.
const SEPARATOR_GAP: f32 = 0.55;
/// Between the ink of two rows in the vertical layout.
const ROW_GAP: f32 = 0.6;
/// Graphs and separators reach this far above the digits' cap height and
/// below their baseline, so they frame the numbers without crowding them.
const OVERHANG: f32 = 0.14;
const GRAPH_WIDTH: f32 = 7.0;
/// Graph to its min / max labels.
const GRAPH_LABEL_GAP: f32 = 0.3;
/// Headroom above the highest frame rate, so the line never touches the top.
const GRAPH_HEADROOM: f32 = 1.08;
/// Graph line and separator thickness.
const STROKE: f32 = 0.08;
/// A frame slower than this fraction of the median frame rate is drawn red.
const GRAPH_SPIKE: f32 = 0.7;
/// Opacity of the area under the graph line.
const GRAPH_FILL: f32 = 0.16;
/// Below this background opacity, text gets a drop shadow to stay readable.
const SHADOW_BELOW_OPACITY: f32 = 0.5;

/// Segoe UI's vertical metrics in ems, used when the font cannot be queried.
const FALLBACK_METRICS: FontMetrics = FontMetrics { ascent: 1.079, cap_height: 0.7 };

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a }
}

fn tone_color(tone: Tone) -> D2D1_COLOR_F {
    match tone {
        Tone::Value => color(0xE8E8E8, 1.0),
        Tone::Secondary => color(0xA6A6A6, 1.0),
        Tone::Dim => color(0x8A8A8A, 1.0),
        Tone::FpsLabel => color(0xFFFFFF, 1.0),
        Tone::FpsValue => color(0x35C84F, 1.0),
        Tone::Cpu => color(0xE2D14F, 1.0),
        Tone::Gpu => color(0x2CC24B, 1.0),
        Tone::Ram => color(0xB387E6, 1.0),
    }
}

const SEPARATOR_COLOR: u32 = 0x5E5E5E;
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
    /// Top-down BGRA pixels, owned by `bitmap`.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    bits: *mut std::ffi::c_void,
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
            Ok(Self { dc, bitmap, previous, bits, width, height })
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

/// Vertical font metrics, in ems.
#[derive(Debug, Clone, Copy, PartialEq)]
struct FontMetrics {
    /// Top of the line box to the baseline.
    ascent: f32,
    /// Baseline to the top of capitals and digits.
    cap_height: f32,
}

/// Text formats for one font size.
struct Fonts {
    size: f32,
    regular: IDWriteTextFormat,
    bold: IDWriteTextFormat,
    small: IDWriteTextFormat,
    small_size: f32,
}

/// A text with its measured width.
struct Text {
    layout: IDWriteTextLayout,
    width: f32,
}

enum MeasuredField<'a> {
    Value { value: Text, unit: Option<Text>, tone: Tone },
    Graph { graph: &'a Graph, max: Option<Text>, min: Option<Text> },
}

struct MeasuredGroup<'a> {
    label: Option<(Text, Tone)>,
    fields: Vec<(MeasuredField<'a>, f32)>,
}

pub struct Overlay {
    hwnd: HWND,
    factory: ID2D1Factory,
    target: ID2D1DCRenderTarget,
    dwrite: IDWriteFactory,
    font_metrics: FontMetrics,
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
            let font_metrics = font_metrics(&dwrite).unwrap_or(FALLBACK_METRICS);

            Ok(Self { hwnd, factory, target, dwrite, font_metrics, fonts: None, surface: None, visible: false })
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
        let SIZE { cx: width, cy: height } = self.render(line, config, scale)?;

        // Flush against the screen corner, like the Steam overlay.
        let position = match config.corner {
            Corner::TopLeft => POINT { x: monitor.left, y: monitor.top },
            Corner::TopRight => POINT { x: monitor.right - width, y: monitor.top },
            Corner::BottomLeft => POINT { x: monitor.left, y: monitor.bottom - height },
            Corner::BottomRight => POINT { x: monitor.right - width, y: monitor.bottom - height },
        };
        self.present(position, SIZE { cx: width, cy: height })
    }

    /// Draws `line` into the off-screen surface at DPI `scale` and returns
    /// the size of the drawn area (the top-left part of the surface).
    fn render(&mut self, line: &Line, config: &Config, scale: f32) -> Result<SIZE> {
        let em = (config.font_size * scale).round();
        self.ensure_fonts(em)?;
        let groups = self.measure_line(line)?;
        let fonts = self.fonts.as_ref().expect("fonts were just created");
        let small_em = fonts.small_size;

        let px = |ems: f32| (ems * em).round();
        let metrics = self.font_metrics;
        let cap = (metrics.cap_height * em).round();
        let stroke = (STROKE * em).max(1.0).round();
        let spacing =
            Spacing { label_gap: px(LABEL_GAP), field_gap: px(FIELD_GAP), separator: 2.0 * px(SEPARATOR_GAP) + stroke };
        let shapes: Vec<GroupShape> = groups
            .iter()
            .map(|g| GroupShape {
                label: g.label.as_ref().map(|(text, _)| text.width),
                fields: g.fields.iter().map(|(_, width)| *width).collect(),
            })
            .collect();
        let placement = place(&shapes, config.orientation == Orientation::Vertical, spacing);

        let (pad_x, pad_y, row_gap, overhang) = (px(PADDING_X), px(PADDING_Y), px(ROW_GAP), px(OVERHANG));
        let rows = placement.rows as f32;
        let width = (placement.width + 2.0 * pad_x).ceil() as i32;
        let height = (2.0 * pad_y + rows * cap + (rows - 1.0) * row_gap) as i32;
        self.ensure_surface(width, height)?;
        let surface = self.surface.as_ref().expect("surface was just created");

        // Where to draw a text so that its cap height starts at `ink_top`.
        let main_y = |ink_top: f32| ink_top - ((metrics.ascent - metrics.cap_height) * em).round();
        let small_y = |ink_top: f32| ink_top - ((metrics.ascent - metrics.cap_height) * small_em).round();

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
            let draw_text = |text: &Text, x: f32, y: f32, tone: Tone| -> Result<()> {
                if let Some(shadow) = &shadow {
                    let at = Vector2 { x: (x + stroke).round(), y: (y + stroke).round() };
                    self.target.DrawTextLayout(at, &text.layout, shadow, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                let brush = self.target.CreateSolidColorBrush(&tone_color(tone), None)?;
                let at = Vector2 { x: x.round(), y: y.round() };
                self.target.DrawTextLayout(at, &text.layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                Ok(())
            };
            let ink_top = |row: usize| pad_y + row as f32 * (cap + row_gap);

            let separator = self.target.CreateSolidColorBrush(&color(SEPARATOR_COLOR, 1.0), None)?;
            for &(x, row) in &placement.separators {
                let left = (pad_x + x + px(SEPARATOR_GAP)).round();
                let top = ink_top(row);
                let bar = D2D_RECT_F { left, top: top - overhang, right: left + stroke, bottom: top + cap + overhang };
                self.target.FillRectangle(&bar, &separator);
            }

            for (group, spot) in groups.iter().zip(&placement.groups) {
                let top = ink_top(spot.row);
                if let Some((label, tone)) = &group.label {
                    draw_text(label, pad_x + spot.label_x, main_y(top), *tone)?;
                }
                for ((field, _), x) in group.fields.iter().zip(&spot.field_x) {
                    let x = pad_x + x;
                    match field {
                        MeasuredField::Value { value, unit, tone } => {
                            draw_text(value, x, main_y(top), *tone)?;
                            if let Some(unit) = unit {
                                draw_text(unit, x + value.width + px(UNIT_GAP), small_y(top), *tone)?;
                            }
                        }
                        MeasuredField::Graph { graph, max, min } => {
                            let plot = D2D_RECT_F {
                                left: x,
                                top: top - overhang,
                                right: x + px(GRAPH_WIDTH),
                                bottom: top + cap + overhang,
                            };
                            self.draw_graph(graph, plot, stroke)?;
                            let label_x = plot.right + px(GRAPH_LABEL_GAP);
                            let small_cap = (metrics.cap_height * small_em).round();
                            if let Some(max) = max {
                                draw_text(max, label_x, small_y(plot.top), Tone::Secondary)?;
                            }
                            if let Some(min) = min {
                                draw_text(min, label_x, small_y(plot.bottom - small_cap), Tone::Secondary)?;
                            }
                        }
                    }
                }
            }
            self.target.EndDraw(None, None)?;
        }
        Ok(SIZE { cx: width, cy: height })
    }

    /// Measures every label and field of `line` with the current fonts.
    fn measure_line<'a>(&self, line: &'a Line) -> Result<Vec<MeasuredGroup<'a>>> {
        let fonts = self.fonts.as_ref().expect("fonts are created before measuring");
        let em = fonts.size;
        let mut groups = Vec::with_capacity(line.len());
        for group in line {
            let label = match &group.label {
                Some(label) => Some((self.text(&fonts.bold, &label.text)?, label.tone)),
                None => None,
            };
            let mut fields = Vec::with_capacity(group.fields.len());
            for field in &group.fields {
                fields.push(match field {
                    Field::Value { text, unit, tone } => {
                        let value = self.text(&fonts.regular, text)?;
                        let unit = match unit {
                            Some(unit) => Some(self.text(&fonts.small, unit)?),
                            None => None,
                        };
                        let width = value.width + unit.as_ref().map_or(0.0, |u| (UNIT_GAP * em).round() + u.width);
                        (MeasuredField::Value { value, unit, tone: *tone }, width)
                    }
                    Field::Graph(graph) => {
                        let label = |v: f32| self.text(&fonts.small, &format!("{:.0}", v.round()));
                        let has_data = graph.points.len() >= 2;
                        let max = if has_data { Some(label(graph.max())?) } else { None };
                        let min = if has_data { Some(label(graph.min())?) } else { None };
                        // Reserve room for three-digit labels so the width stays stable.
                        let label_width = label(888.0)?.width;
                        let width = ((GRAPH_WIDTH + GRAPH_LABEL_GAP) * em).round() + label_width.ceil();
                        (MeasuredField::Graph { graph, max, min }, width)
                    }
                });
            }
            groups.push(MeasuredGroup { label, fields });
        }
        Ok(groups)
    }

    /// Frame-rate graph: a filled area under a line. Each column is the
    /// slowest frame in its bucket, so stutters stay visible; frames well
    /// below the median are drawn red.
    fn draw_graph(&self, graph: &Graph, plot: D2D_RECT_F, stroke: f32) -> Result<()> {
        let columns = ((plot.right - plot.left) / (1.5 * stroke)) as usize;
        let values = bucket_min(&graph.points, columns.max(2));
        if values.len() < 2 {
            return Ok(());
        }
        let mut sorted = graph.points.clone();
        sorted.sort_by(f32::total_cmp);
        let spike_below = sorted[sorted.len() / 2] * GRAPH_SPIKE;
        let points = graph_points(&values, graph.max() * GRAPH_HEADROOM, plot, stroke);

        // SAFETY: called between BeginDraw and EndDraw on our render target;
        // the geometry is created, filled and released here.
        unsafe {
            let green = color(GRAPH_COLOR, 1.0);
            let area = self.factory.CreatePathGeometry()?;
            let sink = area.Open()?;
            sink.BeginFigure(Vector2 { x: plot.left, y: plot.bottom }, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&points);
            sink.AddLines(&[Vector2 { x: plot.right, y: plot.bottom }]);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            let fill = self.target.CreateSolidColorBrush(&D2D1_COLOR_F { a: GRAPH_FILL, ..green }, None)?;
            self.target.FillGeometry(&area, &fill, None);

            let normal = self.target.CreateSolidColorBrush(&green, None)?;
            let spike = self.target.CreateSolidColorBrush(&color(GRAPH_SPIKE_COLOR, 1.0), None)?;
            for (pair, value) in points.windows(2).zip(values.windows(2)) {
                let brush = if value[0] < spike_below || value[1] < spike_below { &spike } else { &normal };
                self.target.DrawLine(pair[0], pair[1], brush, stroke, None::<&ID2D1StrokeStyle>);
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

    fn text(&self, format: &IDWriteTextFormat, text: &str) -> Result<Text> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: valid factory and text format.
        let layout = unsafe { self.dwrite.CreateTextLayout(&utf16, format, 10_000.0, 10_000.0) }?;
        let width = metrics(&layout)?.widthIncludingTrailingWhitespace;
        Ok(Text { layout, width })
    }

    fn ensure_fonts(&mut self, size: f32) -> Result<()> {
        if self.fonts.as_ref().is_some_and(|f| (f.size - size).abs() < 0.01) {
            return Ok(());
        }
        let create = |weight: DWRITE_FONT_WEIGHT, size: f32| {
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
        let small_size = (size * SMALL_TEXT).round();
        self.fonts = Some(Fonts {
            size,
            regular: create(DWRITE_FONT_WEIGHT_NORMAL, size)?,
            bold: create(DWRITE_FONT_WEIGHT_BOLD, size)?,
            small: create(DWRITE_FONT_WEIGHT_NORMAL, small_size)?,
            small_size,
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

/// Ascent and cap height of the overlay font, from the installed font file.
fn font_metrics(dwrite: &IDWriteFactory) -> Option<FontMetrics> {
    // SAFETY: COM calls with out-pointers to stack values; every object is
    // reference counted and released when dropped.
    let m = unsafe {
        let mut collection: Option<IDWriteFontCollection> = None;
        dwrite.GetSystemFontCollection(&mut collection, false).ok()?;
        let collection = collection?;
        let (mut index, mut exists) = (0u32, BOOL(0));
        collection.FindFamilyName(FONT_FAMILY, &mut index, &mut exists).ok()?;
        if !exists.as_bool() {
            return None;
        }
        let font = collection
            .GetFontFamily(index)
            .ok()?
            .GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)
            .ok()?;
        let mut m = DWRITE_FONT_METRICS::default();
        font.GetMetrics(&mut m);
        m
    };
    let units = f32::from(m.designUnitsPerEm);
    (units > 0.0 && m.capHeight > 0)
        .then(|| FontMetrics { ascent: f32::from(m.ascent) / units, cap_height: f32::from(m.capHeight) / units })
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

/// Graph vertices spread evenly across `plot`, from 0 at the bottom to
/// `top_value` at the top, kept half a stroke inside so the line is not cut.
fn graph_points(values: &[f32], top_value: f32, plot: D2D_RECT_F, stroke: f32) -> Vec<Vector2> {
    let (top, bottom) = (plot.top + stroke / 2.0, plot.bottom - stroke / 2.0);
    let step = (plot.right - plot.left) / (values.len().max(2) - 1) as f32;
    let range = top_value.max(1.0);
    values
        .iter()
        .enumerate()
        .map(|(i, v)| Vector2 {
            x: plot.left + i as f32 * step,
            y: bottom - (v / range).clamp(0.0, 1.0) * (bottom - top),
        })
        .collect()
}

/// Spacing between items, in pixels.
#[derive(Debug, Clone, Copy)]
struct Spacing {
    label_gap: f32,
    field_gap: f32,
    /// Whole slot taken by a separator: gap, bar, gap.
    separator: f32,
}

/// Widths of a group's label and fields.
struct GroupShape {
    label: Option<f32>,
    fields: Vec<f32>,
}

/// Where a group is drawn.
#[derive(Debug, PartialEq)]
struct GroupSpot {
    row: usize,
    label_x: f32,
    field_x: Vec<f32>,
}

#[derive(Debug, PartialEq)]
struct Placement {
    groups: Vec<GroupSpot>,
    /// Start of each separator slot, with its row.
    separators: Vec<(f32, usize)>,
    /// Widest row.
    width: f32,
    rows: usize,
}

/// A label wider than this many times the narrowest one ("1% LOW" next to
/// "FPS") does not widen the value column; it only pushes its own row.
const LONG_LABEL: f32 = 1.5;

/// Lays groups out. Horizontally they share one row, split by separators.
/// Vertically each group gets a row, and the values start in one column
/// after the widest short label, so the numbers line up.
fn place(groups: &[GroupShape], vertical: bool, spacing: Spacing) -> Placement {
    let fields_from = |x: f32, fields: &[f32]| -> (Vec<f32>, f32) {
        let mut x = x;
        let mut spots = Vec::with_capacity(fields.len());
        for (i, width) in fields.iter().enumerate() {
            if i > 0 {
                x += spacing.field_gap;
            }
            spots.push(x);
            x += width;
        }
        (spots, x)
    };

    let mut placement = Placement { groups: Vec::new(), separators: Vec::new(), width: 0.0, rows: 1 };
    if vertical {
        let narrowest = groups.iter().filter_map(|g| g.label).reduce(f32::min);
        let column = groups
            .iter()
            .filter_map(|g| g.label)
            .filter(|w| narrowest.is_some_and(|n| *w <= n * LONG_LABEL))
            .reduce(f32::max)
            .map_or(0.0, |widest| widest + spacing.label_gap);
        for (row, group) in groups.iter().enumerate() {
            let start = group.label.map_or(column, |w| column.max(w + spacing.label_gap));
            let (field_x, end) = fields_from(start, &group.fields);
            placement.width = placement.width.max(end);
            placement.groups.push(GroupSpot { row, label_x: 0.0, field_x });
        }
        placement.rows = groups.len().max(1);
    } else {
        let mut x = 0.0;
        for (i, group) in groups.iter().enumerate() {
            if i > 0 {
                placement.separators.push((x, 0));
                x += spacing.separator;
            }
            let label_x = x;
            if let Some(label) = group.label {
                x += label + spacing.label_gap;
            }
            let (field_x, end) = fields_from(x, &group.fields);
            x = end;
            placement.groups.push(GroupSpot { row: 0, label_x, field_x });
        }
        placement.width = x;
    }
    placement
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

    const SPACING: Spacing = Spacing { label_gap: 2.0, field_gap: 3.0, separator: 5.0 };

    fn shape(label: Option<f32>, fields: &[f32]) -> GroupShape {
        GroupShape { label, fields: fields.to_vec() }
    }

    #[test]
    fn horizontal_placement_keeps_one_row() {
        // "FPS 60 ↓50" | graph
        let p = place(&[shape(Some(10.0), &[6.0, 4.0]), shape(None, &[20.0])], false, SPACING);
        assert_eq!(
            p,
            Placement {
                groups: vec![
                    GroupSpot { row: 0, label_x: 0.0, field_x: vec![12.0, 21.0] },
                    GroupSpot { row: 0, label_x: 30.0, field_x: vec![30.0] },
                ],
                separators: vec![(25.0, 0)],
                width: 50.0,
                rows: 1,
            }
        );
    }

    #[test]
    fn vertical_placement_aligns_values_in_a_column() {
        // The widest label (14) sets the value column for every row.
        let p = place(&[shape(Some(10.0), &[6.0]), shape(Some(14.0), &[6.0, 6.0]), shape(None, &[8.0])], true, SPACING);
        assert_eq!(
            p,
            Placement {
                groups: vec![
                    GroupSpot { row: 0, label_x: 0.0, field_x: vec![16.0] },
                    GroupSpot { row: 1, label_x: 0.0, field_x: vec![16.0, 25.0] },
                    GroupSpot { row: 2, label_x: 0.0, field_x: vec![16.0] },
                ],
                separators: vec![],
                width: 31.0,
                rows: 3,
            }
        );
    }

    #[test]
    fn a_long_label_only_pushes_its_own_row() {
        let p =
            place(&[shape(Some(10.0), &[6.0]), shape(Some(30.0), &[6.0]), shape(Some(12.0), &[6.0])], true, SPACING);
        let starts: Vec<f32> = p.groups.iter().map(|g| g.field_x[0]).collect();
        assert_eq!(starts, vec![14.0, 32.0, 14.0]);
    }

    #[test]
    fn unlabeled_vertical_content_starts_at_the_edge() {
        let p = place(&[shape(None, &[6.0])], true, SPACING);
        assert_eq!(p.groups[0].field_x, vec![0.0]);
        assert_eq!(p.width, 6.0);
    }

    #[test]
    fn graph_points_span_the_plot() {
        let plot = D2D_RECT_F { left: 0.0, top: 0.0, right: 10.0, bottom: 12.0 };
        let points = graph_points(&[0.0, 100.0, 50.0], 100.0, plot, 2.0);
        let ys: Vec<f32> = points.iter().map(|p| p.y).collect();
        let xs: Vec<f32> = points.iter().map(|p| p.x).collect();
        assert_eq!(xs, vec![0.0, 5.0, 10.0]);
        assert_eq!(ys, vec![11.0, 1.0, 6.0]);
    }

    #[test]
    fn buckets_keep_the_worst_frame() {
        assert_eq!(bucket_min(&[60.0, 10.0, 60.0, 60.0], 2), vec![10.0, 60.0]);
        assert_eq!(bucket_min(&[1.0, 2.0], 5), vec![1.0, 2.0]);
    }
}
