//! Drag files out of the drawn list.
//!
//! A move past the drag slop on a row used to hide this list and hand the
//! folder to Explorer. The selection is already here, so `SHDoDragDrop` starts
//! from that selection. The data object is the one
//! `IShellFolder::GetUIObjectOf` builds for these children: `CF_HDROP` and
//! `Shell IDList Array`. No preferred effect is stored. The drop target reads
//! the keys and chooses copy, move, or a shortcut.
//!
//! The drag image comes from `IDragSourceHelper` when the shell object does not
//! already carry one. The bitmap is a strip of this list around the pointer,
//! with the selection count when more than one row is going. `GiveFeedback`
//! stays on the default cursors so the shell can show that image.
//!
//! A button mask of zero cancels on the first `QueryContinueDrag`, before a
//! drop target is entered. The harness uses that. A live drag drops only when
//! the button that started it is released. While `busy` is set, a drop onto a
//! subfolder of this list still belongs to the list target. Nested messages
//! must not start a second drag or fall back to Explorer.

use std::cell::Cell;

use crate::imports::*;

struct Offer {
    data: IDataObject,
    // Held so its Drop runs after `data`. Nothing else reads it.
    _pidls: PidlFree,
}

/// Freed after `data`. Fields drop in declaration order, so the shell object
/// releases its copies before these pidls are freed.
struct PidlFree(Vec<*mut ITEMIDLIST>);

impl Drop for PidlFree {
    fn drop(&mut self) {
        for pidl in self.0.drain(..) {
            unsafe { CoTaskMemFree(Some(pidl as _)) };
        }
    }
}

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

struct Busy;

impl Busy {
    fn enter() -> Option<Self> {
        if BUSY.with(|cell| cell.get()) {
            return None;
        }
        BUSY.with(|cell| cell.set(true));
        Some(Self)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.with(|cell| cell.set(false));
    }
}

/// True while `SHDoDragDrop` is on the stack. Nested mouse messages must not
/// start another drag or fall back to Explorer.
pub(crate) fn busy() -> bool {
    BUSY.with(|cell| cell.get())
}

pub(crate) struct DragReport {
    pub entered: bool,
    pub image: bool,
    pub count: usize,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn file_name(path: &str) -> String {
    path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

/// Shell data object for `paths`, which are children of `folder`, in this order.
unsafe fn offer(folder: &str, paths: &[String], owner: HWND) -> Option<Offer> {
    if paths.is_empty() || folder.is_empty() {
        return None;
    }
    let wide = HSTRING::from(folder);
    let item: IShellItem = SHCreateItemFromParsingName(&wide, None).ok()?;
    let shell_folder = item.BindToHandler::<_, IShellFolder>(None, &BHID_SFObject).ok()?;
    let mut pidls = Vec::with_capacity(paths.len());
    for path in paths {
        let name = file_name(path);
        if name.is_empty() {
            continue;
        }
        let mut child = std::ptr::null_mut();
        let child_name = HSTRING::from(&name);
        if shell_folder.ParseDisplayName(HWND::default(), None, &child_name, None, &mut child, std::ptr::null_mut()).is_ok() && !child.is_null() {
            pidls.push(child);
        }
    }
    if pidls.len() != paths.len() {
        for pidl in pidls {
            CoTaskMemFree(Some(pidl as _));
        }
        return None;
    }
    let refs: Vec<*const ITEMIDLIST> = pidls.iter().copied().map(|pidl| pidl as *const ITEMIDLIST).collect();
    let data = match shell_folder.GetUIObjectOf::<IDataObject>(owner, &refs, None) {
        Ok(data) => data,
        Err(_) => {
            for pidl in pidls {
                CoTaskMemFree(Some(pidl as _));
            }
            return None;
        }
    };
    Some(Offer { data, _pidls: PidlFree(pidls) })
}

/// The shell object for a drag, with the child pidls kept alive for its lifetime.
pub(crate) unsafe fn drag_data(folder: &str, paths: &[String], owner: HWND) -> Option<DragData> {
    let offer = offer(folder, paths, owner)?;
    Some(DragData { data: offer.data, _keep: offer._pidls })
}

pub(crate) struct DragData {
    pub data: IDataObject,
    _keep: PidlFree,
}

fn drag_format(name: PCWSTR) -> FORMATETC {
    FORMATETC {
        cfFormat: unsafe { RegisterClipboardFormatW(name) } as u16,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

unsafe fn has_format(data: &IDataObject, name: PCWSTR) -> bool {
    let fmt = drag_format(name);
    fmt.cfFormat != 0 && data.QueryGetData(&fmt) == S_OK
}

/// `CF_HDROP` paths in the order the object stores them.
#[cfg(test)]
unsafe fn hdrop_paths(data: &IDataObject) -> Vec<String> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let Ok(mut medium) = data.GetData(&fmt) else { return Vec::new() };
    let drop = HDROP(medium.u.hGlobal.0);
    let mut paths = Vec::new();
    for index in 0..DragQueryFileW(drop, u32::MAX, None) {
        let need = DragQueryFileW(drop, index, None) as usize;
        let mut buf = vec![0u16; need + 1];
        let got = DragQueryFileW(drop, index, Some(&mut buf)) as usize;
        let path = String::from_utf16_lossy(buf.get(..got).unwrap_or(&[]));
        if !path.is_empty() {
            paths.push(path);
        }
    }
    ReleaseStgMedium(&mut medium);
    paths
}

/// White disc and black digits in the corner. Drawn into the bitmap so the
/// drag image does not call the brush and text APIs from this module.
fn paint_count(bits: *mut u8, width: i32, height: i32, count: usize) {
    let text = format!("{count}");
    let digits: Vec<u8> = text.bytes().filter(|byte| byte.is_ascii_digit()).map(|byte| byte - b'0').collect();
    if digits.is_empty() || width < 40 || height < 24 {
        return;
    }
    let box_w = 8 + digits.len() as i32 * 4;
    let x0 = width - box_w - 4;
    let y0 = height - 18;
    for y in 0..16 {
        for x in 0..box_w {
            put(bits, width, height, x0 + x, y0 + y, 255, 255, 255);
        }
    }
    for (index, digit) in digits.iter().copied().enumerate() {
        blit_digit(bits, width, height, x0 + 4 + index as i32 * 4, y0 + 4, digit);
    }
}

fn put(bits: *mut u8, width: i32, height: i32, x: i32, y: i32, r: u8, g: u8, b: u8) {
    if x < 0 || y < 0 || x >= width || y >= height {
        return;
    }
    let at = ((y as usize * width as usize) + x as usize) * 4;
    unsafe {
        *bits.add(at) = b;
        *bits.add(at + 1) = g;
        *bits.add(at + 2) = r;
        *bits.add(at + 3) = 255;
    }
}

fn blit_digit(bits: *mut u8, width: i32, height: i32, x: i32, y: i32, digit: u8) {
    // 3x5 glyphs, row-major, 1 is ink.
    const GLYPH: [[u8; 15]; 10] = [
        [1, 1, 1, 1, 0, 1, 1, 0, 1, 1, 0, 1, 1, 1, 1],
        [0, 1, 0, 1, 1, 0, 0, 1, 0, 0, 1, 0, 1, 1, 1],
        [1, 1, 1, 0, 0, 1, 1, 1, 1, 1, 0, 0, 1, 1, 1],
        [1, 1, 1, 0, 0, 1, 0, 1, 1, 0, 0, 1, 1, 1, 1],
        [1, 0, 1, 1, 0, 1, 1, 1, 1, 0, 0, 1, 0, 0, 1],
        [1, 1, 1, 1, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 1],
        [1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 0, 1, 1, 1, 1],
        [1, 1, 1, 0, 0, 1, 0, 1, 0, 0, 1, 0, 0, 1, 0],
        [1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1],
        [1, 1, 1, 1, 0, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1],
    ];
    let glyph = GLYPH[digit as usize];
    for row in 0..5 {
        for col in 0..3 {
            if glyph[row * 3 + col] == 1 {
                put(bits, width, height, x + col as i32, y + row as i32, 0, 0, 0);
            }
        }
    }
}

struct MadeImage {
    bitmap: HBITMAP,
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

/// A strip of the list around `origin`, plus the count when several rows go.
unsafe fn list_image(hwnd: HWND, origin: POINT, span: SIZE, count: usize) -> Option<MadeImage> {
    if hwnd.0.is_null() {
        return None;
    }
    let width = span.cx.clamp(32, 256);
    let height = span.cy.clamp(24, 160);
    let window = GetDC(Some(hwnd));
    if window.0.is_null() {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bitmap = CreateDIBSection(Some(window), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok();
    let Some(bitmap) = bitmap else {
        ReleaseDC(Some(hwnd), window);
        return None;
    };
    if bits.is_null() {
        let _ = DeleteObject(bitmap.into());
        ReleaseDC(Some(hwnd), window);
        return None;
    }
    let mem = CreateCompatibleDC(Some(window));
    if mem.0.is_null() {
        let _ = DeleteObject(bitmap.into());
        ReleaseDC(Some(hwnd), window);
        return None;
    }
    let old = SelectObject(mem, bitmap.into());
    let _ = BitBlt(mem, 0, 0, width, height, Some(window), origin.x, origin.y, SRCCOPY);
    if count > 1 {
        paint_count(bits as *mut u8, width, height, count.min(999));
    }
    let nbytes = (width as usize) * (height as usize) * 4;
    let pixels = std::slice::from_raw_parts(bits as *const u8, nbytes).to_vec();
    let _ = SelectObject(mem, old);
    let _ = DeleteDC(mem);
    ReleaseDC(Some(hwnd), window);
    Some(MadeImage { bitmap, width, height, pixels })
}

unsafe fn attach_image(data: &IDataObject, hwnd: HWND, origin: POINT, span: SIZE, count: usize) -> (bool, u32, u32, Vec<u8>) {
    if has_format(data, w!("DragImageBits")) {
        return (true, 0, 0, Vec::new());
    }
    let Ok(helper) = CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) else {
        return (false, 0, 0, Vec::new());
    };
    if let Ok(newer) = helper.cast::<IDragSourceHelper2>() {
        let _ = newer.SetFlags(DSH_ALLOWDROPDESCRIPTIONTEXT.0 as u32);
    }
    if let Some(made) = list_image(hwnd, origin, span, count) {
        let image = SHDRAGIMAGE {
            sizeDragImage: SIZE { cx: made.width, cy: made.height },
            ptOffset: POINT { x: made.width / 2, y: made.height / 2 },
            hbmpDragImage: made.bitmap,
            crColorKey: COLORREF(0xFFFFFFFF),
        };
        if helper.InitializeFromBitmap(&image, data).is_ok() {
            return (true, made.width as u32, made.height as u32, made.pixels);
        }
        let _ = DeleteObject(image.hbmpDragImage.into());
    }
    let point = POINT { x: origin.x, y: origin.y };
    if helper.InitializeFromWindow(Some(hwnd), Some(&point), data).is_ok() && has_format(data, w!("DragImageBits")) {
        return (true, 0, 0, Vec::new());
    }
    (false, 0, 0, Vec::new())
}

/// Start an OLE drag of `paths`. `button` is `MK_LBUTTON` or `MK_RBUTTON`.
/// Zero cancels before a drop target is entered.
pub(crate) unsafe fn begin(folder: &str, paths: &[String], hwnd: HWND, origin: POINT, span: SIZE, button: u32) -> DragReport {
    let count = paths.len();
    let Some(_guard) = Busy::enter() else {
        return DragReport { entered: false, image: false, count, width: 0, height: 0, pixels: Vec::new() };
    };
    let Some(offer) = offer(folder, paths, hwnd) else {
        return DragReport { entered: false, image: false, count, width: 0, height: 0, pixels: Vec::new() };
    };
    let (image, width, height, pixels) = attach_image(&offer.data, hwnd, origin, span, count);
    let source: IDropSource = ListSource { button: Cell::new(button) }.into();
    let allowed = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    // A cancel has no button, so the loop would sit in GetMessage until the
    // owner moved the pointer. A message already in this window's queue wakes
    // it, QueryContinueDrag returns cancel, and no drop target is entered.
    if button == 0 && !hwnd.0.is_null() {
        let _ = PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), LPARAM(0));
        let _ = PostMessageW(Some(hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
    }
    let _ = SHDoDragDrop(Some(hwnd), &offer.data, &source, allowed);
    DragReport { entered: true, image, count, width, height, pixels }
}

#[implement(IDropSource)]
struct ListSource {
    button: Cell<u32>,
}

impl IDropSource_Impl for ListSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, key: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        let button = self.button.get();
        if button == 0 {
            return DRAGDROP_S_CANCEL;
        }
        if key.0 & button != 0 { S_OK } else { DRAGDROP_S_DROP }
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        // The item image is on the data object. The shell draws it with the
        // default copy, move, and shortcut cursors.
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_drag_object_lists_cf_hdrop_in_order_and_offers_an_id_list() {
        let dir = std::path::PathBuf::from(format!(r"C:\WORK\CARGO_TARGET\native-drag\drag-fmt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("one.txt"), b"one").unwrap();
        std::fs::write(dir.join("two.txt"), b"two").unwrap();
        let folder = dir.to_string_lossy().to_string();
        let paths = vec![
            dir.join("one.txt").to_string_lossy().to_string(),
            dir.join("two.txt").to_string_lossy().to_string(),
        ];
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let ole = unsafe { OleInitialize(None).is_ok() };
        let built = unsafe { offer(&folder, &paths, HWND::default()) };
        let got = built.expect("shell drag object");
        let listed = unsafe { hdrop_paths(&got.data) };
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed[0].eq_ignore_ascii_case(&paths[0]), "{}", listed[0]);
        assert!(listed[1].eq_ignore_ascii_case(&paths[1]), "{}", listed[1]);
        assert!(unsafe { has_format(&got.data, w!("Shell IDList Array")) }, "Shell IDList Array missing");
        assert!(unsafe { offer("", &paths, HWND::default()) }.is_none());
        assert!(unsafe { offer(&folder, &[], HWND::default()) }.is_none());
        drop(got);
        if ole {
            unsafe { OleUninitialize() };
        }
        if com {
            unsafe { CoUninitialize() };
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancelled_drag_leaves_the_files_where_they_are() {
        let dir = std::path::PathBuf::from(format!(r"C:\WORK\CARGO_TARGET\native-drag\drag-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("stay.txt");
        let other = dir.join("also.txt");
        std::fs::write(&file, b"stay").unwrap();
        std::fs::write(&other, b"also").unwrap();
        let folder = dir.to_string_lossy().to_string();
        let paths = vec![file.to_string_lossy().to_string(), other.to_string_lossy().to_string()];
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let ole = unsafe { OleInitialize(None).is_ok() };
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("Static"),
                w!("maguro-drag-cancel"),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                220,
                64,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap_or_default();
        let report = unsafe { begin(&folder, &paths, hwnd, POINT { x: 4, y: 4 }, SIZE { cx: 180, cy: 32 }, 0) };
        assert!(report.entered, "SHDoDragDrop did not start");
        assert!(file.is_file(), "a cancelled drag moved the file");
        assert!(other.is_file(), "a cancelled drag moved the second file");
        assert_eq!(std::fs::read(&file).unwrap(), b"stay");
        assert!(report.pixels.iter().any(|byte| *byte != 0), "the count badge was not drawn");
        if !hwnd.0.is_null() {
            assert!(report.image, "the drag helper did not attach an image");
            assert!(!report.pixels.is_empty());
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        if ole {
            unsafe { OleUninitialize() };
        }
        if com {
            unsafe { CoUninitialize() };
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
