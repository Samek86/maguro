//! Direct2D paint for the visible rows. Text formats are cached.
//! Layouts are not kept: each paint draws only the rows it was given.

use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Direct2D::D2D1_BITMAP_INTERPOLATION_MODE_LINEAR;
use windows::Win32::Graphics::DirectWrite::IDWriteInlineObject;
use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS};
use windows::Win32::UI::Shell::{SHGetStockIconInfo, SHSTOCKICONINFO, SHGSI_ICON, SHGSI_SMALLICON, SIID_DOCNOASSOC, SIID_FOLDER};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL, HICON};

use super::layout::{col_left, content_width, ListColors, PxRect, RowLook, COLUMNS};
use crate::{LIST_FONT_BODY, LIST_FONT_META};
use super::model::{Column, Direction, SortSpec};
use crate::ui_face;

pub(crate) struct RowPaint {
    pub name: Vec<u16>,
    pub date: String,
    pub kind: String,
    pub size: String,
    pub dir: bool,
    pub look: RowLook,
    /// Index in the filtered view, not the position inside `Frame::rows`.
    pub slot: usize,
}

pub(crate) struct Frame {
    pub rows: Vec<RowPaint>,
    /// Listing row at the top of the body. A partial paint may start later than this.
    pub view_top: usize,
    pub widths: [i32; 4],
    pub scroll_x: i32,
    pub header_h: i32,
    pub row_h: i32,
    pub radius: i32,
    pub bar: i32,
    pub icon: i32,
    pub icon_gap: i32,
    pub pad_x: i32,
    pub client_w: i32,
    pub colors: ListColors,
    pub sort: SortSpec,
    pub headers: [String; 4],
    pub empty: Option<String>,
    pub dpi: i32,
}

pub(crate) struct Renderer {
    target: ID2D1HwndRenderTarget,
    body: IDWriteTextFormat,
    meta: IDWriteTextFormat,
    head: IDWriteTextFormat,
    size_meta: IDWriteTextFormat,
    size_head: IDWriteTextFormat,
    bg: ID2D1SolidColorBrush,
    header: ID2D1SolidColorBrush,
    text: ID2D1SolidColorBrush,
    sub: ID2D1SolidColorBrush,
    line: ID2D1SolidColorBrush,
    hover: ID2D1SolidColorBrush,
    sel_focus: ID2D1SolidColorBrush,
    sel_idle: ID2D1SolidColorBrush,
    bar_idle: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    folder: Option<ID2D1Bitmap>,
    file: Option<ID2D1Bitmap>,
    dpi: i32,
    dark_bg: u32,
    w: u32,
    h: u32,
}

/// Factories and text formats, once per process. Called on the UI thread before
/// the first folder so the first paint does not create them.
pub(crate) fn warm(dpi: i32) {
    let _ = d2d_factory();
    let _ = dw_factory();
    let _ = text_formats(dpi.max(96));
}

struct TextFormats {
    dpi: i32,
    body: IDWriteTextFormat,
    meta: IDWriteTextFormat,
    head: IDWriteTextFormat,
    size_meta: IDWriteTextFormat,
    size_head: IDWriteTextFormat,
}

impl Clone for TextFormats {
    fn clone(&self) -> Self {
        Self {
            dpi: self.dpi,
            body: self.body.clone(),
            meta: self.meta.clone(),
            head: self.head.clone(),
            size_meta: self.size_meta.clone(),
            size_head: self.size_head.clone(),
        }
    }
}

fn text_formats(dpi: i32) -> windows::core::Result<TextFormats> {
    static CACHE: OnceLock<std::sync::Mutex<Option<TextFormats>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = cache.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(hit) = guard.as_ref().filter(|formats| formats.dpi == dpi) {
        return Ok(hit.clone());
    }
    let built = build_formats(dpi)?;
    *guard = Some(built.clone());
    Ok(built)
}

fn build_formats(dpi: i32) -> windows::core::Result<TextFormats> {
    let scale = dpi.max(96) as f32 / 96.0;
    let body_px = LIST_FONT_BODY as f32 * scale;
    let meta_px = LIST_FONT_META as f32 * scale;
    Ok(TextFormats {
        dpi,
        body: text_format(DWRITE_FONT_WEIGHT_NORMAL, false, body_px)?,
        meta: text_format(DWRITE_FONT_WEIGHT_NORMAL, false, meta_px)?,
        head: text_format(DWRITE_FONT_WEIGHT_MEDIUM, false, body_px)?,
        size_meta: text_format(DWRITE_FONT_WEIGHT_NORMAL, true, meta_px)?,
        size_head: text_format(DWRITE_FONT_WEIGHT_MEDIUM, true, body_px)?,
    })
}

fn d2d_factory() -> &'static ID2D1Factory {
    static F: OnceLock<ID2D1Factory> = OnceLock::new();
    F.get_or_init(|| {
        super::timing::mark("d2d_factory_begin");
        let factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("d2d factory") };
        super::timing::mark("d2d_factory_end");
        factory
    })
}

fn dw_factory() -> &'static IDWriteFactory {
    static F: OnceLock<IDWriteFactory> = OnceLock::new();
    F.get_or_init(|| {
        super::timing::mark("dwrite_factory_begin");
        let factory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("dwrite factory") };
        super::timing::mark("dwrite_factory_end");
        factory
    })
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xff) as f32 / 255.0,
        g: ((rgb >> 8) & 0xff) as f32 / 255.0,
        b: (rgb & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

fn text_format(weight: DWRITE_FONT_WEIGHT, align_right: bool, dip: f32) -> windows::core::Result<IDWriteTextFormat> {
    // An empty locale is the user default. A null locale is E_INVALIDARG.
    let locale = windows::core::w!("");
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
            presentOptions: D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS,
        };
        super::timing::mark("hwnd_target_begin");
        let target = unsafe { d2d_factory().CreateHwndRenderTarget(&props, &hwnd_props)? };
        super::timing::mark("hwnd_target_end");
        // 96 DPI makes one unit one physical pixel, the same space as InvalidateRect.
        unsafe { target.SetDpi(96.0, 96.0) };
        super::timing::mark("text_formats_begin");
        let formats = text_formats(dpi.max(96))?;
        super::timing::mark("text_formats_end");
        let bg = solid(&target, colors.bg)?;
        let header = solid(&target, colors.header)?;
        let text = solid(&target, colors.text)?;
        let sub = solid(&target, colors.sub)?;
        let line = solid(&target, colors.line)?;
        let hover = solid(&target, colors.hover)?;
        let sel_focus = solid(&target, colors.sel_focus)?;
        let sel_idle = solid(&target, colors.sel_idle)?;
        let bar_idle = solid(&target, colors.bar_idle)?;
        let accent = solid(&target, colors.accent)?;
        let icon_px = crate::ui::px(dpi, 16).max(1) as u32;
        super::timing::mark("stock_icons_begin");
        let folder = stock_bitmap(&target, SIID_FOLDER, icon_px);
        let file = stock_bitmap(&target, SIID_DOCNOASSOC, icon_px);
        super::timing::mark("stock_icons_end");
        Ok(Self {
            target,
            body: formats.body,
            meta: formats.meta,
            head: formats.head,
            size_meta: formats.size_meta,
            size_head: formats.size_head,
            bg,
            header,
            text,
            sub,
            line,
            hover,
            sel_focus,
            sel_idle,
            bar_idle,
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
        self.sel_focus = solid(&self.target, colors.sel_focus)?;
        self.sel_idle = solid(&self.target, colors.sel_idle)?;
        self.bar_idle = solid(&self.target, colors.bar_idle)?;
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

    /// `full` clears the client. Otherwise each clip is filled and drawn on its own,
    /// so a hole between two dirty rows stays as it was.
    pub(crate) fn paint(&mut self, frame: &Frame, clips: &[PxRect], header: bool, full: bool) -> bool {
        unsafe { self.target.BeginDraw() };
        if full {
            unsafe { self.target.Clear(Some(&color(frame.colors.bg))) };
            if header {
                self.header_bar(frame);
            }
            if frame.rows.is_empty() {
                if let Some(text) = &frame.empty {
                    self.centered(text, frame);
                }
            } else {
                self.rows(frame);
            }
        } else {
            for rect in clips {
                if rect.right <= rect.left || rect.bottom <= rect.top {
                    continue;
                }
                let bounds = d2rect(rect.left as f32, rect.top as f32, rect.right as f32, rect.bottom as f32);
                unsafe { self.target.PushAxisAlignedClip(&bounds, D2D1_ANTIALIAS_MODE_ALIASED) };
                fill(&self.target, &bounds, &self.bg);
                if header {
                    self.header_bar(frame);
                }
                self.rows(frame);
                unsafe { self.target.PopAxisAlignedClip() };
            }
        }
        match unsafe { self.target.EndDraw(None, None) } {
            Err(err) if err.code() == D2DERR_RECREATE_TARGET => false,
            _ => true,
        }
    }

    fn row_back(&self, frame: &Frame, look: RowLook, top: i32, bottom: i32) {
        let (fill, bar) = match look {
            RowLook::Normal => return,
            RowLook::Hover => (&self.hover, None),
            RowLook::SelectedFocus => (&self.sel_focus, Some(&self.accent)),
            RowLook::SelectedIdle => (&self.sel_idle, Some(&self.bar_idle)),
        };
        let right = frame.client_w.max(1) as f32;
        let rr = D2D1_ROUNDED_RECT {
            rect: d2rect(0.0, top as f32 + 1.0, right, bottom as f32 - 1.0),
            radiusX: frame.radius as f32,
            radiusY: frame.radius as f32,
        };
        if rr.rect.bottom <= rr.rect.top || rr.rect.right <= rr.rect.left {
            return;
        }
        unsafe { self.target.FillRoundedRectangle(&rr, fill) };
        if let Some(bar_brush) = bar {
            let clip = d2rect(0.0, top as f32, frame.bar.max(1) as f32, bottom as f32);
            unsafe {
                self.target.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                self.target.FillRoundedRectangle(&rr, bar_brush);
                self.target.PopAxisAlignedClip();
            }
        }
    }

    fn header_bar(&self, frame: &Frame) {
        let width = content_width(&frame.widths).max(frame.client_w.saturating_add(frame.scroll_x)).max(1) as f32;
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
        }
    }

    fn rows(&self, frame: &Frame) {
        for row in &frame.rows {
            let top = frame.header_h + (row.slot as i32 - frame.view_top as i32) * frame.row_h;
            let bottom = top + frame.row_h;
            self.row_back(frame, row.look, top, bottom);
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
            text_left += frame.icon + frame.icon_gap;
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
        let format = if column == Column::Size { &self.size_meta } else { &self.meta };
        draw_str(&self.target, text, format, &rect, &self.sub);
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
