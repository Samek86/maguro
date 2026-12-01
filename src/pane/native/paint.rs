//! Direct2D paint for the visible rows. Text formats are cached.
//! Layouts are not kept: each paint draws only the rows it was given.

use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, ID2D1StrokeStyle};
use windows::Win32::Graphics::DirectWrite::IDWriteInlineObject;
use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS};
use windows::Win32::UI::Shell::{SHGetStockIconInfo, SHSTOCKICONINFO, SHGSI_ICON, SHGSI_SMALLICON, SIID_DOCNOASSOC, SIID_FOLDER};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL, HICON};

use super::layout::{col_left, content_width, ListColors, COLUMNS};
use super::model::{Column, Direction, SortSpec};
use crate::ui_face;

pub(crate) struct RowPaint {
    pub name: Vec<u16>,
    pub date: String,
    pub kind: String,
    pub size: String,
    pub dir: bool,
    pub hover: bool,
    pub focus: bool,
}

pub(crate) struct Frame {
    pub rows: Vec<RowPaint>,
    pub row0: usize,
    pub widths: [i32; 4],
    pub scroll_x: i32,
    pub header_h: i32,
    pub row_h: i32,
    pub radius: i32,
    pub icon: i32,
    pub pad_x: i32,
    pub colors: ListColors,
    pub sort: SortSpec,
    pub headers: [String; 4],
    pub empty: Option<String>,
    pub dpi: i32,
}

pub(crate) struct Renderer {
    target: ID2D1HwndRenderTarget,
    body: IDWriteTextFormat,
    head: IDWriteTextFormat,
    size_body: IDWriteTextFormat,
    size_head: IDWriteTextFormat,
    bg: ID2D1SolidColorBrush,
    header: ID2D1SolidColorBrush,
    text: ID2D1SolidColorBrush,
    sub: ID2D1SolidColorBrush,
    line: ID2D1SolidColorBrush,
    hover: ID2D1SolidColorBrush,
    focus: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    folder: Option<ID2D1Bitmap>,
    file: Option<ID2D1Bitmap>,
    dpi: i32,
    dark_bg: u32,
    w: u32,
    h: u32,
}

fn d2d_factory() -> &'static ID2D1Factory {
    static F: OnceLock<ID2D1Factory> = OnceLock::new();
    F.get_or_init(|| unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("d2d factory") })
}

fn dw_factory() -> &'static IDWriteFactory {
    static F: OnceLock<IDWriteFactory> = OnceLock::new();
    F.get_or_init(|| unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("dwrite factory") })
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xff) as f32 / 255.0,
        g: ((rgb >> 8) & 0xff) as f32 / 255.0,
        b: (rgb & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

fn text_format(weight: u32, align_right: bool, dip: f32) -> windows::core::Result<IDWriteTextFormat> {
    // An empty locale is the user default. A null locale is E_INVALIDARG.
    let locale = windows::core::w!("");
    let weight = if weight >= 600 { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
    let mut format = create_format(ui_face(), weight, dip, locale);
    if format.is_err() {
        format = create_format("Segoe UI", weight, dip, locale);
    }
    let format = format?;
    unsafe {
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = format.SetTextAlignment(if align_right { DWRITE_TEXT_ALIGNMENT_TRAILING } else { DWRITE_TEXT_ALIGNMENT_LEADING });
        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
        let _ = format.SetTrimming(&trim, None::<&IDWriteInlineObject>);
    }
    Ok(format)
}

fn create_format(face: &str, weight: DWRITE_FONT_WEIGHT, dip: f32, locale: PCWSTR) -> windows::core::Result<IDWriteTextFormat> {
    let wide: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { dw_factory().CreateTextFormat(PCWSTR(wide.as_ptr()), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, dip, locale) }
}

impl Renderer {
    pub(crate) fn new(hwnd: HWND, dpi: i32, colors: &ListColors, w: u32, h: u32) -> windows::core::Result<Self> {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_UNKNOWN,
                alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 0.0,
            dpiY: 0.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U { width: w.max(1), height: h.max(1) },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let target = unsafe { d2d_factory().CreateHwndRenderTarget(&props, &hwnd_props)? };
        unsafe { target.SetDpi(dpi as f32, dpi as f32) };
        let dip = crate::ui::FONT_PX as f32;
        let bg = solid(&target, colors.bg)?;
        let header = solid(&target, colors.header)?;
        let text = solid(&target, colors.text)?;
        let sub = solid(&target, colors.sub)?;
        let line = solid(&target, colors.line)?;
        let hover = solid(&target, colors.hover)?;
        let focus = solid(&target, colors.focus)?;
        let accent = solid(&target, colors.accent)?;
        let icon_px = crate::ui::px(dpi, 16).max(1) as u32;
        let folder = stock_bitmap(&target, SIID_FOLDER, icon_px);
        let file = stock_bitmap(&target, SIID_DOCNOASSOC, icon_px);
        Ok(Self {
            target,
            body: text_format(400, false, dip)?,
            head: text_format(600, false, dip)?,
            size_body: text_format(400, true, dip)?,
            size_head: text_format(600, true, dip)?,
            bg,
            header,
            text,
            sub,
            line,
            hover,
            focus,
            accent,
            folder,
            file,
            dpi,
            dark_bg: colors.bg,
            w,
            h,
        })
    }

    fn recolor(&mut self, colors: &ListColors) -> windows::core::Result<()> {
        self.bg = solid(&self.target, colors.bg)?;
        self.header = solid(&self.target, colors.header)?;
        self.text = solid(&self.target, colors.text)?;
        self.sub = solid(&self.target, colors.sub)?;
        self.line = solid(&self.target, colors.line)?;
        self.hover = solid(&self.target, colors.hover)?;
        self.focus = solid(&self.target, colors.focus)?;
        self.accent = solid(&self.target, colors.accent)?;
        self.dark_bg = colors.bg;
        Ok(())
    }

    pub(crate) fn prepare(&mut self, hwnd: HWND, dpi: i32, colors: &ListColors, w: u32, h: u32) -> bool {
        if dpi != self.dpi || w == 0 || h == 0 {
            return false;
        }
        if colors.bg != self.dark_bg {
            if self.recolor(colors).is_err() {
                return false;
            }
        }
        if w != self.w || h != self.h {
            let size = D2D_SIZE_U { width: w.max(1), height: h.max(1) };
            if unsafe { self.target.Resize(&size) }.is_err() {
                return false;
            }
            self.w = w;
            self.h = h;
            let _ = hwnd;
        }
        true
    }

    pub(crate) fn paint(&mut self, frame: &Frame) -> bool {
        unsafe { self.target.BeginDraw() };
        unsafe { self.target.Clear(Some(&color(frame.colors.bg))) };
        self.header_bar(frame);
        if frame.rows.is_empty() {
            if let Some(text) = &frame.empty {
                self.centered(text, frame);
            }
        } else {
            self.rows(frame);
        }
        match unsafe { self.target.EndDraw(None, None) } {
            Err(err) if err.code() == D2DERR_RECREATE_TARGET => false,
            _ => true,
        }
    }

    fn header_bar(&self, frame: &Frame) {
        let width = (frame.widths.iter().sum::<i32>() as f32).max(1.0);
        let header = d2rect(-frame.scroll_x as f32, 0.0, -frame.scroll_x as f32 + width, frame.header_h as f32);
        fill(&self.target, &header, &self.header);
        let y1 = frame.header_h as f32 - 1.0;
        line(&self.target, 0.0, y1, width, y1, &self.line);
        for (i, column) in COLUMNS.iter().copied().enumerate() {
            let left = col_left(&frame.widths, i) - frame.scroll_x;
            let right = left + frame.widths[i];
            let text_right = right - frame.pad_x - if frame.sort.column == column { frame.pad_x + frame.icon / 2 } else { 0 };
            let rect = d2rect((left + frame.pad_x) as f32, 0.0, text_right as f32, frame.header_h as f32);
            let format = if column == Column::Size { &self.size_head } else { &self.head };
            draw_str(&self.target, &frame.headers[i], format, &rect, &self.text);
            if frame.sort.column == column {
                let arrow = if frame.sort.direction == Direction::Ascending { "\u{25B2}" } else { "\u{25BC}" };
                let arect = d2rect((right - frame.pad_x - frame.icon) as f32, 0.0, (right - 2) as f32, frame.header_h as f32);
                draw_str(&self.target, arrow, &self.head, &arect, &self.accent);
            }
            if i + 1 < COLUMNS.len() {
                let x = right as f32;
                line(&self.target, x, 4.0, x, frame.header_h as f32 - 4.0, &self.line);
            }
        }
    }

    fn rows(&self, frame: &Frame) {
        let width = content_width(&frame.widths).max(frame.scroll_x + 1) as f32;
        for (n, row) in frame.rows.iter().enumerate() {
            let top = frame.header_h + (n as i32) * frame.row_h;
            let bottom = top + frame.row_h;
            if row.hover || row.focus {
                let inset = 2.0f32;
                let rr = D2D1_ROUNDED_RECT {
                    rect: d2rect(inset, top as f32 + 1.0, width.max(inset + 4.0) - frame.scroll_x as f32, bottom as f32 - 1.0),
                    radiusX: frame.radius as f32,
                    radiusY: frame.radius as f32,
                };
                let brush = if row.hover { &self.hover } else { &self.focus };
                unsafe { self.target.FillRoundedRectangle(&rr, brush) };
                if row.focus {
                    unsafe { self.target.DrawRoundedRectangle(&rr, &self.accent, 1.0, None::<&ID2D1StrokeStyle>) };
                }
            }
            let index = frame.row0 + n;
            let _ = index;
            self.cell(frame, row, top, Column::Name, &row.name, row.dir);
            self.cell_str(frame, row, top, Column::DateModified, &row.date);
            self.cell_str(frame, row, top, Column::Type, &row.kind);
            self.cell_str(frame, row, top, Column::Size, &row.size);
        }
    }

    fn cell(&self, frame: &Frame, _row: &RowPaint, top: i32, column: Column, units: &[u16], dir: bool) {
        let i = super::layout::col_index(column);
        let left = col_left(&frame.widths, i) - frame.scroll_x;
        let mut text_left = left + frame.pad_x;
        if column == Column::Name {
            let icon = if dir { self.folder.as_ref() } else { self.file.as_ref() };
            if let Some(bitmap) = icon {
                let y = top as f32 + (frame.row_h - frame.icon) as f32 / 2.0;
                let dest = d2rect(text_left as f32, y, (text_left + frame.icon) as f32, y + frame.icon as f32);
                unsafe { let _ = self.target.DrawBitmap(bitmap, Some(&dest), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None); }
            }
            text_left += frame.icon + frame.pad_x / 2;
        }
        let right = left + frame.widths[i] - frame.pad_x;
        let rect = d2rect(text_left as f32, top as f32, right as f32, (top + frame.row_h) as f32);
        draw_units(&self.target, units, &self.body, &rect, &self.text);
    }

    fn cell_str(&self, frame: &Frame, _row: &RowPaint, top: i32, column: Column, text: &str) {
        let i = super::layout::col_index(column);
        let left = col_left(&frame.widths, i) - frame.scroll_x + frame.pad_x;
        let right = col_left(&frame.widths, i) - frame.scroll_x + frame.widths[i] - frame.pad_x;
        let rect = d2rect(left as f32, top as f32, right as f32, (top + frame.row_h) as f32);
        let format = if column == Column::Size { &self.size_body } else { &self.body };
        let brush = if column == Column::Name { &self.text } else { &self.sub };
        let brush = if column == Column::DateModified || column == Column::Type || column == Column::Size { &self.text } else { brush };
        draw_str(&self.target, text, format, &rect, brush);
    }

    fn centered(&self, text: &str, frame: &Frame) {
        let rect = d2rect(0.0, frame.header_h as f32, self.w as f32, self.h as f32);
        draw_str(&self.target, text, &self.body, &rect, &self.sub);
    }
}

fn solid(target: &ID2D1HwndRenderTarget, rgb: u32) -> windows::core::Result<ID2D1SolidColorBrush> {
    unsafe { target.CreateSolidColorBrush(&color(rgb), None) }
}

fn d2rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

fn fill(target: &ID2D1HwndRenderTarget, rect: &D2D_RECT_F, brush: &ID2D1SolidColorBrush) {
    unsafe { target.FillRectangle(rect, brush) };
}

fn line(target: &ID2D1HwndRenderTarget, x0: f32, y0: f32, x1: f32, y1: f32, brush: &ID2D1SolidColorBrush) {
    let left = x0.min(x1);
    let right = x0.max(x1).max(left + 1.0);
    let top = y0.min(y1);
    let bottom = y0.max(y1).max(top + 1.0);
    fill(target, &d2rect(left, top, right, bottom), brush);
}

fn draw_str(target: &ID2D1HwndRenderTarget, text: &str, format: &IDWriteTextFormat, rect: &D2D_RECT_F, brush: &ID2D1SolidColorBrush) {
    if text.is_empty() || rect.right <= rect.left {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    draw_units(target, &wide, format, rect, brush);
}

fn draw_units(target: &ID2D1HwndRenderTarget, units: &[u16], format: &IDWriteTextFormat, rect: &D2D_RECT_F, brush: &ID2D1SolidColorBrush) {
    if units.is_empty() || rect.right <= rect.left {
        return;
    }
    unsafe {
        target.DrawText(units, format, rect, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }
}

fn stock_bitmap(target: &ID2D1HwndRenderTarget, id: windows::Win32::UI::Shell::SHSTOCKICONID, px: u32) -> Option<ID2D1Bitmap> {
    let mut info = SHSTOCKICONINFO { cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
    if unsafe { SHGetStockIconInfo(id, SHGSI_ICON | SHGSI_SMALLICON, &mut info) }.is_err() {
        return None;
    }
    let icon = info.hIcon;
    let bitmap = icon_bitmap(target, icon, px);
    if !icon.0.is_null() {
        unsafe { let _ = DestroyIcon(icon); }
    }
    bitmap
}

fn icon_bitmap(target: &ID2D1HwndRenderTarget, icon: HICON, px: u32) -> Option<ID2D1Bitmap> {
    if icon.0.is_null() || px == 0 {
        return None;
    }
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: px as i32, biHeight: -(px as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return None;
        };
        let old = SelectObject(dc, dib.into());
        let _ = DrawIconEx(dc, 0, 0, icon, px as i32, px as i32, 0, None, DI_NORMAL);
        premultiply(bits as *mut u32, (px * px) as usize);
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT { format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bitmap = target.CreateBitmap(D2D_SIZE_U { width: px, height: px }, Some(bits as *const _), px * 4, &props).ok();
        SelectObject(dc, old);
        let _ = DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ(dib.0));
        let _ = DeleteDC(dc);
        bitmap
    }
}

fn premultiply(pixels: *mut u32, n: usize) {
    if pixels.is_null() || n == 0 {
        return;
    }
    let pixels = unsafe { std::slice::from_raw_parts_mut(pixels, n) };
    for pixel in pixels {
        let c = *pixel;
        let a = (c >> 24) & 0xff;
        if a == 0 {
            *pixel = 0;
            continue;
        }
        let scale = |ch: u32| (ch * a / 255) & 0xff;
        *pixel = (a << 24) | (scale((c >> 16) & 0xff) << 16) | (scale((c >> 8) & 0xff) << 8) | scale(c & 0xff);
    }
}
