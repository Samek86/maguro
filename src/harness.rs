//! Test-only channel for the drawn file list.
//!
//! Set `MAGURO_HARNESS` to a short suffix (`letters`, digits, `-`, `_`). This
//! process creates `\\.\pipe\maguro-harness-<suffix>` and nothing else listens.
//! A value that is already `\\.\pipe\<suffix>` is used as the full name. The
//! pipe is local to this logon session, owned by the current user, and is not
//! created when the variable is unset — including a normal release launch.
//! Do not point it at a TCP port.
//!
//! One UTF-8 JSON object per line, one JSON object back. Every object has
//! `v` (protocol 1) and `ok`. Unknown commands return an error and do not
//! crash. Commands run on the UI thread except `key` and `char`, which are posted
//! to a window of this process, and `wait`, which polls `ready`.
//!
//! ```text
//! {"v":1,"cmd":"ready"}
//! {"v":1,"cmd":"visible"}
//! {"v":1,"cmd":"navigate","path":"C:\\work"}
//! {"v":1,"cmd":"scroll","delta":-3}
//! {"v":1,"cmd":"key","vk":40,"shift":true,"target":"list"}
//! {"v":1,"cmd":"char","text":"사과"}
//! {"v":1,"cmd":"rename"}
//! {"v":1,"cmd":"new-folder"}
//! {"v":1,"cmd":"new-file"}
//! {"v":1,"cmd":"ime","text":"가나다"}
//! {"v":1,"cmd":"shot","path":"C:\\temp\\list.png","target":"main"}
//! {"v":1,"cmd":"dragstart","image":"C:\\temp\\drag.png"}
//! {"v":1,"cmd":"drophover","name":"inbox","paths":["C:\\\\work\\\\a.txt"],"shot":"C:\\\\temp\\\\hover.png"}
//! {"v":1,"cmd":"dropon","name":"inbox","paths":["C:\\\\work\\\\a.txt"],"copy":true}
//! {"v":1,"cmd":"selop","op":"pattern","desel":false}
//! {"v":1,"cmd":"theme","name":"dark"}
//! {"v":1,"cmd":"filter","text":"alpha"}
//! {"v":1,"cmd":"chrome"}
//! {"v":1,"cmd":"dblclick","index":0}
//! {"v":1,"cmd":"wheel","delta":-120}
//! ```
//!
//! `state`, `visible`, `point`, `click`, `menu`, `key`, and the other list
//! commands answer for the hosted Explorer list as well as the drawn list.

use std::cell::Cell;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, IWICBitmapEncoder, IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Com::{STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::core::Interface;

use crate::imports::*;
use crate::pane::native::{
    arm_counters, armed, channel_drag, channel_drop_at, channel_drop_begin, channel_drop_commit, channel_drop_end, channel_focus, channel_group, channel_menu_point, channel_mode, channel_open, channel_point, channel_scroll, channel_state, channel_toggle_group, channel_uia, channel_up, channel_view, counter_snapshot, flush_list, list_hwnd, reset_counters, selected_count, selected_paths, showing, zone_client, ChannelPick, ChannelScroll, ChannelView, DropAim, DropReport,
};

pub(crate) const WM_HARNESS: u32 = WM_APP + 142;
const SLOT_MAGIC: u32 = 0x4D_47_48_31;
const MAX_LINE: usize = 64 * 1024;

static NAME: OnceLock<Option<String>> = OnceLock::new();
static MAIN: AtomicIsize = AtomicIsize::new(0);
static KEY_VK: AtomicU32 = AtomicU32::new(0);
static KEY_SEEN: AtomicBool = AtomicBool::new(false);
static CHAR_DONE: AtomicU32 = AtomicU32::new(0);

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: *mut c_void, hdc: *mut c_void, flags: u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
}

/// Read the env var. Safe to call once, before the first list paint.
pub(crate) fn arm() {
    let raw = std::env::var("MAGURO_HARNESS").ok();
    let name = raw.as_deref().and_then(pipe_name);
    if raw.as_ref().is_some_and(|value| !value.trim().is_empty()) && name.is_none() {
        crate::crash::log("MAGURO_HARNESS is set but is not a usable pipe suffix");
    }
    if name.is_some() {
        arm_counters();
    }
    let _ = NAME.set(name);
}

/// Start the pipe thread. The window must already exist. No-op when [`arm`] found nothing.
pub(crate) fn serve(main: HWND) {
    if main.0.is_null() {
        return;
    }
    MAIN.store(main.0 as isize, Ordering::Release);
    let Some(Some(name)) = NAME.get() else { return };
    let name = name.clone();
    let _ = std::thread::Builder::new().name("maguro-list-channel".into()).spawn(move || server(name));
}

/// A posted `WM_CHAR` reached the list. `char` waits until each one has been taken.
pub(crate) fn note_char() {
    if !armed() {
        return;
    }
    CHAR_DONE.fetch_add(1, Ordering::Release);
}

/// The message loop saw a key for this process. Used so `key` can wait until
/// the posted press is actually taken off the queue.
pub(crate) fn note_posted_key(hwnd: HWND, vk: u16) {
    if !armed() {
        return;
    }
    let want = KEY_VK.load(Ordering::Acquire);
    if want == 0 || want != vk as u32 || !hwnd_owned(hwnd) {
        return;
    }
    KEY_SEEN.store(true, Ordering::Release);
}

/// `WM_HARNESS`. `lp` is a [`Slot`] owned by the pipe thread, which is blocked
/// in `SendMessageTimeout` for this call.
pub(crate) fn on_ui(lp: LPARAM) -> LRESULT {
    let Some(slot) = slot_mut(lp) else { return LRESULT(0) };
    if busy_enter() {
        slot.reply = fail("the channel is already handling a command");
        return LRESULT(1);
    }
    let request = slot.request.clone();
    let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch_ui(&request))).unwrap_or_else(|_| fail("command failed"));
    if let Some(slot) = slot_mut(lp) {
        slot.reply = reply;
    }
    busy_leave();
    LRESULT(1)
}

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn busy_enter() -> bool {
    BUSY.with(|cell| {
        if cell.get() {
            true
        } else {
            cell.set(true);
            false
        }
    })
}

fn busy_leave() {
    BUSY.with(|cell| cell.set(false));
}

struct Slot {
    magic: u32,
    request: String,
    reply: String,
}

fn slot_mut(lp: LPARAM) -> Option<&'static mut Slot> {
    if lp.0 == 0 {
        return None;
    }
    let slot = unsafe { &mut *(lp.0 as *mut Slot) };
    (slot.magic == SLOT_MAGIC).then_some(slot)
}

/// `Some(full pipe path)` or `None` when `value` is empty or not a safe suffix.
pub(crate) fn pipe_name(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let suffix = value.strip_prefix(r"\\.\pipe\").or_else(|| value.strip_prefix(r"\\?\pipe\")).unwrap_or(value);
    let prefixed = value.len() != suffix.len();
    if !safe_suffix(suffix) {
        return None;
    }
    if prefixed {
        Some(format!(r"\\.\pipe\{suffix}"))
    } else {
        Some(format!(r"\\.\pipe\maguro-harness-{suffix}"))
    }
}

fn safe_suffix(text: &str) -> bool {
    !text.is_empty() && text.len() <= 80 && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn server(name: String) {
    let Ok(sa) = pipe_security() else {
        crate::crash::log("list channel: the pipe security descriptor was rejected");
        return;
    };
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let pipe = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            MAX_LINE as u32,
            MAX_LINE as u32,
            0,
            Some(&sa.attr),
        )
    };
    sa.free();
    if pipe.is_invalid() {
        crate::crash::log("list channel: CreateNamedPipe failed");
        return;
    }
    loop {
        let connected = unsafe { ConnectNamedPipe(pipe, None) };
        let ok = match connected {
            Ok(()) => true,
            Err(err) => win32_code(&err) == ERROR_PIPE_CONNECTED.0,
        };
        if ok && same_session(pipe) {
            session(pipe);
        }
        let _ = unsafe { DisconnectNamedPipe(pipe) };
    }
}

struct PipeSecurity {
    attr: SECURITY_ATTRIBUTES,
    sd: PSECURITY_DESCRIPTOR,
}

impl PipeSecurity {
    fn free(self) {
        if !self.sd.0.is_null() {
            unsafe { let _ = LocalFree(Some(HLOCAL(self.sd.0))); }
        }
    }
}

/// Owner-only DACL. Combined with `PIPE_REJECT_REMOTE_CLIENTS` and a session check.
fn pipe_security() -> Result<PipeSecurity> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:P(A;;GA;;;OW)"), SDDL_REVISION_1, &mut sd, None)? };
    let attr = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: windows_core::BOOL(0),
    };
    Ok(PipeSecurity { attr, sd })
}

fn same_session(pipe: HANDLE) -> bool {
    let mut client = 0u32;
    if unsafe { GetNamedPipeClientProcessId(pipe, &mut client) }.is_err() || client == 0 {
        return false;
    }
    let mut ours = 0u32;
    let mut theirs = 0u32;
    let current = unsafe { GetCurrentProcessId() };
    let ok = unsafe { ProcessIdToSessionId(current, &mut ours) != 0 && ProcessIdToSessionId(client, &mut theirs) != 0 };
    ok && ours == theirs
}

fn session(pipe: HANDLE) {
    let mut pending = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let result = unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) };
        if result.is_err() || read == 0 {
            if !pending.is_empty() {
                let _ = write_reply(pipe, &handle_bytes(&pending));
            }
            return;
        }
        pending.extend_from_slice(&buf[..read as usize]);
        if pending.len() > MAX_LINE {
            let _ = write_reply(pipe, &fail("request is too long"));
            return;
        }
        while let Some(cut) = pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = pending.drain(..=cut).collect();
            let reply = handle_bytes(&line);
            if write_reply(pipe, &reply).is_err() {
                return;
            }
        }
    }
}

fn handle_bytes(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let line = text.trim().trim_matches('\u{feff}');
    if line.is_empty() {
        return fail("empty request");
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle_line(line))).unwrap_or_else(|_| fail("command failed"))
}

fn handle_line(line: &str) -> String {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => return fail("request is not json"),
    };
    let Some(version) = value.get("v").and_then(|item| item.as_u64()) else {
        return fail("missing version");
    };
    if version != 1 {
        return fail("unsupported version");
    }
    let cmd = value.get("cmd").and_then(|item| item.as_str()).unwrap_or("");
    let reply = match cmd {
        "copy" => post_list_chord(0x43, true, false),
        "cut" => post_list_chord(0x58, true, false),
        "paste" => post_list_chord(0x56, true, false),
        "delete" => {
            let shift = value.get("shift").and_then(|item| item.as_bool()).unwrap_or(false);
            post_list_chord(0x2E, false, shift)
        }
        "key" => handle_key(&value),
        "char" => handle_char(&value),
        "click" => handle_click(&value),
        "wheel" => handle_wheel(&value),
        "state" => state_with_scroll(),
        "dblclick" => handle_dblclick(&value),
        "menu" => handle_menu(&value),
        "band" => handle_band(&value),
        "select-all" => handle_select_all(),
        "clear" => handle_clear(),
        "wait" => handle_wait(&value),
        "wait-quiet" => handle_wait_quiet(&value),
        "counters" => counters_reply(),
        "counters_reset" => {
            reset_counters();
            counters_reply()
        }
        "icons" => icons_reply(),
        "icons_reset" => {
            crate::pane::native::icons::reset_stats();
            icons_reply()
        }
        "thumbs" => thumbs_reply(),
        "thumbs_reset" => {
            crate::pane::native::thumbs::reset_stats();
            thumbs_reply()
        }
        "new-folder" => handle_new_item(true),
        "new-file" => handle_new_item(false),
        "folder" | "selection" | "focus" | "visible" | "info" | "ready" | "navigate" | "scroll" | "select" | "shot" | "view" | "group" | "toggle-group" | "open" | "up" | "rename" | "ime" | "dragstart" | "drophover" | "dropat" | "dropend" | "dropon" | "status" | "preview" | "peek" | "pick" | "column" | "sort" | "mark" | "native" | "stars" | "selop" | "pane-tab" | "win-tab" | "session" | "locate" | "nav-up" | "nav-back" | "nav-forward" | "reconnect" | "jump-folders" | "dialog-menu" | "uia" | "theme" | "filter" | "chrome" | "refresh" | "focus-list" | "mods" | "rename-hwnd" | "dismiss-confirm" | "rename-set" | "rename-commit" | "rename-cancel" | "pane-focus" => call_ui(line),
        "" => fail("missing command"),
        other => fail(&format!("unknown command: {other}")),
    };
    echo_id(&value, reply)
}

fn echo_id(request: &Value, reply: String) -> String {
    let Some(id) = request.get("id") else { return reply };
    let Ok(mut body) = serde_json::from_str::<Value>(&reply) else { return reply };
    if let Some(map) = body.as_object_mut() {
        map.entry("id").or_insert_with(|| id.clone());
    }
    serde_json::to_string(&body).unwrap_or(reply)
}

fn handle_wait(value: &Value) -> String {
    let timeout_ms = value.get("timeout_ms").and_then(|item| item.as_u64()).unwrap_or(10_000).clamp(1, 120_000);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut last;
    loop {
        last = call_ui(r#"{"v":1,"cmd":"ready"}"#);
        if flag(&last, "ready") {
            return last;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let Ok(mut body) = serde_json::from_str::<Value>(&last) else {
        return fail("timed out waiting for ready");
    };
    if let Some(map) = body.as_object_mut() {
        map.insert("ok".into(), json!(false));
        map.insert("error".into(), json!("timed out waiting for ready"));
        map.insert("v".into(), json!(1));
    }
    serde_json::to_string(&body).unwrap_or_else(|_| fail("timed out waiting for ready"))
}

fn handle_wait_quiet(value: &Value) -> String {
    let timeout_ms = value.get("timeout_ms").and_then(|item| item.as_u64()).unwrap_or(10_000).clamp(1, 120_000);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut last;
    loop {
        last = call_ui(r#"{"v":1,"cmd":"state"}"#);
        if let Some(answer) = quiet_answer(&last) {
            return answer;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let Ok(mut body) = serde_json::from_str::<Value>(&last) else {
        return fail("timed out waiting for the watcher to go quiet");
    };
    if let Some(map) = body.as_object_mut() {
        map.insert("ok".into(), json!(false));
        map.insert("quiet".into(), json!(false));
        map.insert("error".into(), json!("timed out waiting for the watcher to go quiet"));
        map.insert("v".into(), json!(1));
    }
    serde_json::to_string(&body).unwrap_or_else(|_| fail("timed out waiting for the watcher to go quiet"))
}

/// `Some` when the list is quiet, or when the channel cannot answer. `None` while a batch is still open.
fn quiet_answer(body: &str) -> Option<String> {
    let Ok(mut value) = serde_json::from_str::<Value>(body) else {
        return Some(fail("state was not json"));
    };
    if value.get("ok") == Some(&json!(false)) {
        return Some(body.to_string());
    }
    let pending = value.get("watch").and_then(|watch| watch.get("pending")).and_then(|item| item.as_bool());
    match pending {
        Some(true) => None,
        Some(false) | None => {
            if let Some(map) = value.as_object_mut() {
                map.insert("quiet".into(), json!(true));
            }
            Some(serde_json::to_string(&value).unwrap_or_else(|_| body.to_string()))
        }
    }
}

fn handle_key(value: &Value) -> String {
    let Some(vk) = value.get("vk").and_then(|item| item.as_u64()).filter(|vk| *vk <= u16::MAX as u64) else {
        return fail("key needs an integer vk");
    };
    let vk = vk as u16;
    let ctrl = value.get("ctrl").and_then(|item| item.as_bool()).unwrap_or(false);
    let alt = value.get("alt").and_then(|item| item.as_bool()).unwrap_or(false);
    let shift = value.get("shift").and_then(|item| item.as_bool()).unwrap_or(false);
    let target = value.get("target").and_then(|item| item.as_str()).unwrap_or("list");
    let rename_open = rename_edit_hwnd();
    if target == "list" && rename_open.is_none() {
        let _ = call_ui(r#"{"v":1,"cmd":"focus-list"}"#);
    }
    let info = call_ui(r#"{"v":1,"cmd":"info"}"#);
    let mut hwnd = match hwnd_from_info(&info, target) {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    if target == "list" {
        if let Some(edit) = rename_open {
            hwnd = edit;
        }
    }
    if !hwnd_owned(hwnd) {
        return fail("the target window is not part of this process");
    }
    apply_mods(ctrl, shift, alt);
    KEY_SEEN.store(false, Ordering::Release);
    KEY_VK.store(vk as u32, Ordering::Release);
    let down = if alt { WM_SYSKEYDOWN } else { WM_KEYDOWN };
    let up = if alt { WM_SYSKEYUP } else { WM_KEYUP };
    let posted = post_chord(hwnd, vk, ctrl, alt, shift, down, up);
    let mut seen = posted && wait_key(Duration::from_secs(2));
    if posted && !seen && target == "list" {
        let main = main_hwnd();
        if hwnd_owned(main) {
            KEY_SEEN.store(false, Ordering::Release);
            KEY_VK.store(vk as u32, Ordering::Release);
            let _ = post_chord(main, vk, ctrl, alt, shift, down, up);
            seen = wait_key(Duration::from_secs(2));
        }
    }
    KEY_VK.store(0, Ordering::Release);
    restore_mods();
    if !posted {
        return fail("the key could not be posted");
    }
    if !seen {
        return fail("the key was not dispatched");
    }
    finish(json!({"posted": true, "vk": vk, "target": target}))
}

fn post_list_chord(vk: u16, ctrl: bool, shift: bool) -> String {
    let hwnd = match list_from_info() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    if !hwnd_owned(hwnd) {
        return fail("the target window is not part of this process");
    }
    apply_mods(ctrl, shift, false);
    KEY_SEEN.store(false, Ordering::Release);
    KEY_VK.store(vk as u32, Ordering::Release);
    let posted = post_chord(hwnd, vk, ctrl, false, shift, WM_KEYDOWN, WM_KEYUP);
    let seen = posted && wait_key(Duration::from_secs(2));
    KEY_VK.store(0, Ordering::Release);
    restore_mods();
    if vk == 0x2E {
        std::thread::sleep(Duration::from_millis(200));
        let _ = call_ui(r#"{"v":1,"cmd":"dismiss-confirm"}"#);
    }
    if !posted {
        return fail("the key could not be posted");
    }
    if !seen {
        return fail("the key was not dispatched");
    }
    finish(json!({"posted": true, "vk": vk, "ctrl": ctrl, "shift": shift}))
}

fn handle_char(value: &Value) -> String {
    let Some(text) = value.get("text").and_then(|item| item.as_str()).filter(|text| !text.is_empty()) else {
        return fail("char needs text");
    };
    let edit = rename_edit_hwnd();
    if edit.is_none() {
        let _ = call_ui(r#"{"v":1,"cmd":"focus-list"}"#);
    }
    let hwnd = if let Some(edit) = edit { edit } else { match list_from_info() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    } };
    if !hwnd_owned(hwnd) {
        return fail("the target window is not part of this process");
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let before = CHAR_DONE.load(Ordering::Acquire);
    // VK_PACKET carries no character. WM_CHAR is the typed text, including
    // Hangul and kana. The key messages bracket it the way a real key does.
    // An open rename edit takes the characters directly. VK_PACKET is not a
    // character there, and the edit counts each WM_CHAR.
    const VK_PACKET: u16 = 0xE7;
    let mut ok = true;
    let mut post = |msg: u32, key: u16| {
        ok &= unsafe { PostMessageW(Some(hwnd), msg, WPARAM(key as usize), LPARAM(1)).is_ok() };
    };
    if edit.is_none() {
        post(WM_KEYDOWN, VK_PACKET);
    }
    for unit in &units {
        post(WM_CHAR, *unit);
    }
    if edit.is_none() {
        post(WM_KEYUP, VK_PACKET);
    }
    if !ok {
        return fail("the character could not be posted");
    }
    let want = before.saturating_add(units.len() as u32);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        if CHAR_DONE.load(Ordering::Acquire) >= want {
            return settle_state();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if CHAR_DONE.load(Ordering::Acquire) >= want {
        settle_state()
    } else {
        fail("the character was not dispatched")
    }
}

fn hwnd_from_info(info: &str, target: &str) -> std::result::Result<HWND, String> {
    let body: Value = serde_json::from_str(info).map_err(|_| "the window did not answer".to_string())?;
    if body.get("ok").and_then(|item| item.as_bool()) != Some(true) {
        let message = body.get("error").and_then(|item| item.as_str()).unwrap_or("the window did not answer");
        return Err(message.to_string());
    }
    let field = match target {
        "main" => "main_hwnd",
        "list" => "list_hwnd",
        "pattern" => "pattern_edit",
        _ => return Err("target must be list, main, or pattern".to_string()),
    };
    let bits = body.get(field).and_then(|item| item.as_i64()).unwrap_or(0);
    if bits == 0 {
        return Err(match target {
            "list" => "native list is not showing".to_string(),
            "pattern" => "pattern box is not open".to_string(),
            _ => "main window is not open".to_string(),
        });
    }
    Ok(HWND(bits as *mut c_void))
}

fn post_chord(hwnd: HWND, vk: u16, ctrl: bool, alt: bool, shift: bool, down: u32, up: u32) -> bool {
    let mut ok = true;
    let mut post = |msg: u32, key: u16| {
        ok &= unsafe { PostMessageW(Some(hwnd), msg, WPARAM(key as usize), LPARAM(1)).is_ok() };
    };
    if ctrl {
        post(WM_KEYDOWN, VK_CONTROL.0);
    }
    if alt {
        post(WM_SYSKEYDOWN, VK_MENU.0);
    }
    if shift {
        post(WM_KEYDOWN, VK_SHIFT.0);
    }
    post(down, vk);
    post(up, vk);
    if shift {
        post(WM_KEYUP, VK_SHIFT.0);
    }
    if alt {
        post(WM_SYSKEYUP, VK_MENU.0);
    }
    if ctrl {
        post(WM_KEYUP, VK_CONTROL.0);
    }
    ok
}

fn wait_key(limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if KEY_SEEN.load(Ordering::Acquire) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    KEY_SEEN.load(Ordering::Acquire)
}

fn call_ui(request: &str) -> String {
    let bits = MAIN.load(Ordering::Acquire);
    if bits == 0 {
        return fail("window is not ready");
    }
    let hwnd = HWND(bits as *mut c_void);
    if !hwnd_owned(hwnd) {
        return fail("main window is not part of this process");
    }
    let mut slot = Slot { magic: SLOT_MAGIC, request: request.to_string(), reply: String::new() };
    let mut result = 0usize;
    let lp = LPARAM(&mut slot as *mut Slot as isize);
    let code = unsafe { SendMessageTimeoutW(hwnd, WM_HARNESS, WPARAM(0), lp, SMTO_NORMAL, 120_000, Some(&mut result)) };
    if code.0 == 0 || slot.reply.is_empty() {
        return fail("the window did not answer");
    }
    slot.reply
}

fn dispatch_ui(line: &str) -> String {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => return fail("request is not json"),
    };
    let cmd = value.get("cmd").and_then(|item| item.as_str()).unwrap_or("");
    match cmd {
        "folder" => folder_reply(),
        "selection" => selection_reply(),
        "focus" if !value.get("index").is_some() && !value.get("name").is_some() => focus_reply(),
        "focus" => focus_act(&value, false),
        "select" => focus_act(&value, true),
        "visible" => visible_reply(),
        "info" => info_reply(),
        "ready" => ready_reply(),
        "navigate" => navigate_reply(&value),
        "scroll" => scroll_reply(&value),
        "view" => view_reply(&value),
        "column" => column_reply(&value),
        "sort" => sort_reply(&value),
        "state" => state_reply(),
        "status" => status_reply(),
        "preview" => preview_reply(&value),
        "peek" => peek_reply(&value),
        "pick" => pick_reply(&value),
        "open" => open_reply(&value),
        "up" => up_reply(),
        "group" => group_reply(&value),
        "toggle-group" => toggle_group_reply(&value),
        "shot" => shot_reply(&value),
        "dragstart" => dragstart_reply(&value),
        "drophover" => drophover_reply(&value),
        "dropat" => dropat_reply(&value),
        "dropend" => dropend_reply(),
        "dropon" => dropon_reply(&value),
        "point" => point_reply(&value),
        "rename" => rename_reply(),
        "mark" => mark_reply(&value),
        "native" => native_reply(&value),
        "stars" => stars_reply(),
        "selop" => selop_reply(&value),
        "pane-tab" => pane_tab_reply(&value),
        "win-tab" => win_tab_reply(&value),
        "session" => session_reply(&value),
        "locate" => locate_reply(&value),
        "nav-up" => nav_up_reply(),
        "nav-back" => nav_hist_reply(true),
        "nav-forward" => nav_hist_reply(false),
        "theme" => theme_reply(&value),
        "filter" => filter_reply(&value),
        "chrome" => chrome_reply(),
        "refresh" => refresh_reply(),
        "focus-list" => focus_list_reply(),
        "mods" => mods_reply(&value),
        "rename-hwnd" => rename_hwnd_reply(),
        "dismiss-confirm" => dismiss_confirm_reply(),
        "rename-set" => rename_set_reply(&value),
        "rename-commit" => rename_key_reply(0x0D),
        "rename-cancel" => rename_key_reply(0x1B),
        "pane-focus" => pane_focus_reply(),
        "wheel" => wheel_reply(&value),
        "vscroll" => vscroll_reply(&value),
        "select-range" => select_range_reply(&value),
        "shift-click" => shift_click_reply(&value),
        "reconnect" => reconnect_reply(&value),
        "jump-folders" => jump_folders_reply(),
        "dialog-menu" => dialog_menu_reply(&value),
        "uia" => uia_reply(),
        "new-folder" => new_item_reply(true),
        "new-file" => new_item_reply(false),
        "ime" => ime_reply(&value),
        other => fail(&format!("unknown command: {other}")),
    }
}

fn folder_reply() -> String {
    let (active, path, panes) = crate::app(|app| {
        let active = app.s.active;
        let path = app.s.paths.get(active).cloned().unwrap_or_default();
        let panes: Vec<Value> = app
            .s
            .paths
            .iter()
            .enumerate()
            .take(crate::MAXP)
            .map(|(index, path)| {
                let native = app.panes.get(index).and_then(|pane| pane.as_ref()).is_some_and(|pane| pane.list.is_native());
                json!({"index": index, "path": path, "kind": kind_name(native)})
            })
            .collect();
        (active, path, panes)
    });
    finish(json!({"active": active, "path": path, "panes": panes}))
}

fn selection_reply() -> String {
    let pane = crate::active_pane();
    if !showing(pane) {
        return finish(json!({"names": [], "count": 0, "wired": false, "selection": "not_wired"}));
    }
    if showing(pane) {
        let paths = selected_paths(pane, 50).unwrap_or_default();
        let names: Vec<&str> = paths.iter().map(|(path, _)| path.as_str()).collect();
        let count = selected_count(pane).unwrap_or(0);
        return finish(json!({"names": names, "count": count, "wired": true, "selection": "native"}));
    }
    match unsafe { crate::harness_shell::shell_state(pane) } {
        Ok(state) => {
            let names = state.get("selected_names").cloned().unwrap_or(json!([]));
            let count = state.get("selected").cloned().unwrap_or(json!(0));
            finish(json!({"names": names, "count": count, "wired": true, "selection": "explorer"}))
        }
        Err(message) => fail(&message),
    }
}

fn point_reply(value: &Value) -> String {
    let pane = crate::active_pane();
    let background = value.get("background").and_then(|item| item.as_bool()) == Some(true);
    let empty = value.get("empty").and_then(|item| item.as_bool()).unwrap_or(false);
    let right = value.get("right").and_then(|item| item.as_bool()).unwrap_or(false);
    let index = value.get("index").and_then(|item| item.as_i64());
    if !showing(pane) {
        return match unsafe { crate::harness_shell::shell_point(pane, index, empty, background, right) } {
            Ok((x, y)) => finish(json!({"x": x, "y": y, "kind": "explorer"})),
            Err(message) => fail(&message),
        };
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    if background {
        return match channel_menu_point(hwnd) {
            Some((x, y)) => finish(json!({"x": x, "y": y})),
            None => fail("native list is not showing"),
        };
    }
    if right {
        if let Some(view) = native_view() {
            let x = (view.widths.iter().sum::<i32>() + 12).max(8);
            let y = view.header_h + (view.row_h / 2).max(8);
            return finish(json!({"x": x, "y": y}));
        }
    }
    match channel_point(hwnd, index, empty) {
        Ok((x, y)) => finish(json!({"x": x, "y": y})),
        Err(message) => fail(&message),
    }
}

/// Right-click or the Apps / Shift+F10 menu. Reads the open menu, then closes it.
/// A menu item is never invoked.
fn handle_menu(value: &Value) -> String {
    let shift = value.get("shift").and_then(|item| item.as_bool()).unwrap_or(false);
    let kbd = value.get("kbd").and_then(|item| item.as_bool()).unwrap_or(false);
    let bg = value.get("bg").and_then(|item| item.as_bool()).unwrap_or(false);
    let index = value.get("index").and_then(|item| item.as_i64());
    let shot = value.get("shot").and_then(|item| item.as_str()).filter(|path| !path.is_empty()).map(PathBuf::from);
    if let Some(path) = &shot {
        if path_blocked(path) {
            return fail("that path is not a place the channel may write");
        }
    }
    let hwnd = match list_from_info() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    if !hwnd_owned(hwnd) {
        return fail("the target window is not part of this process");
    }
    let _ = call_ui(r#"{"v":1,"cmd":"focus-list"}"#);
    if kbd {
        apply_mods(false, shift, false);
    }
    if kbd && !bg {
        if let Some(index) = index {
            if index < 0 {
                return fail("menu item index is out of range");
            }
            let focused = call_ui(&json!({"v": 1, "cmd": "focus", "index": index}).to_string());
            if serde_json::from_str::<Value>(&focused).ok().and_then(|body| body.get("ok").and_then(|item| item.as_bool())) != Some(true) {
                if kbd {
                    restore_mods();
                }
                return focused;
            }
        }
    }
    let before = menu_hwnds();
    let started = Instant::now();
    if !post_menu(hwnd, index, bg, shift, kbd) {
        if kbd {
            restore_mods();
        }
        return fail("the menu gesture could not be posted");
    }
    let mut menu = wait_menu(&before, Duration::from_secs(8));
    if menu.is_none() && kbd {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CONTEXTMENU, WPARAM(1), LPARAM(-1)) };
        menu = wait_menu(&before, Duration::from_secs(8));
    }
    if kbd {
        restore_mods();
    }
    let Some(menu) = menu.or_else(|| wait_menu(&before, Duration::from_secs(20))) else {
        return fail("the menu did not open");
    };
    let open_ms = started.elapsed().as_millis() as u64;
    let (count, labels) = read_menu(menu);
    let shot_result = shot.as_ref().map(|path| capture_menu_scene(path, menu));
    cancel_menu(menu);
    let _ = wait_menu_gone(menu, Duration::from_secs(3));
    let mut shot_body = None;
    if let Some(result) = shot_result {
        match result {
            Ok((width, height)) => {
                let path = shot.as_ref().map(|path| path.display().to_string()).unwrap_or_default();
                shot_body = Some(json!({"path": path, "width": width, "height": height}));
            }
            Err(message) => return fail(&message),
        }
    }
    let mut body = json!({"open_ms": open_ms, "count": count, "labels": labels, "closed": true});
    if let Some(shot) = shot_body {
        if let Some(map) = body.as_object_mut() {
            map.insert("shot".into(), shot);
        }
    }
    finish(body)
}

fn post_menu(hwnd: HWND, index: Option<i64>, bg: bool, shift: bool, kbd: bool) -> bool {
    if kbd && bg {
        let mut ok = true;
        if shift {
            ok &= unsafe { PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(VK_SHIFT.0 as usize), LPARAM(1)).is_ok() };
        }
        ok &= unsafe { PostMessageW(Some(hwnd), WM_CONTEXTMENU, WPARAM(1), LPARAM(-1)).is_ok() };
        if shift {
            ok &= unsafe { PostMessageW(Some(hwnd), WM_KEYUP, WPARAM(VK_SHIFT.0 as usize), LPARAM(1)).is_ok() };
        }
        return ok;
    }
    if kbd {
        let vk = if shift { VK_F10.0 } else { VK_APPS.0 };
        return post_chord(hwnd, vk, false, false, shift, WM_KEYDOWN, WM_KEYUP);
    }
    let point = if bg {
        call_ui(r#"{"v":1,"cmd":"point","background":true}"#)
    } else if let Some(index) = index {
        call_ui(&json!({"v": 1, "cmd": "point", "index": index}).to_string())
    } else {
        return false;
    };
    let Some((x, y)) = point_xy(&point) else { return false };
    post_right(hwnd, x, y, shift)
}

fn post_right(hwnd: HWND, x: i32, y: i32, shift: bool) -> bool {
    post_right_msg(hwnd, WM_RBUTTONDOWN, x, y, shift, true) && post_right_msg(hwnd, WM_RBUTTONUP, x, y, shift, false)
}

fn post_right_msg(hwnd: HWND, msg: u32, x: i32, y: i32, shift: bool, down: bool) -> bool {
    if !hwnd_owned(hwnd) {
        return false;
    }
    let mut flags = 0u32;
    if down {
        flags |= MK_RBUTTON.0;
    }
    if shift {
        flags |= MK_SHIFT.0;
    }
    let lp = ((y as u16 as u32) << 16) | (x as u16 as u32);
    unsafe { PostMessageW(Some(hwnd), msg, WPARAM(flags as usize), LPARAM(lp as isize)).is_ok() }
}

fn menu_hwnds() -> Vec<isize> {
    let mut found = Vec::new();
    unsafe { let _ = EnumWindows(Some(enum_menu), LPARAM(&mut found as *mut Vec<isize> as isize)); }
    found
}

unsafe extern "system" fn enum_menu(hwnd: HWND, lp: LPARAM) -> BOOL {
    let found = &mut *(lp.0 as *mut Vec<isize>);
    if menu_window(hwnd) {
        found.push(hwnd.0 as isize);
    }
    BOOL(1)
}

fn menu_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() || !hwnd_owned(hwnd) || unsafe { !IsWindowVisible(hwnd).as_bool() } {
        return false;
    }
    let mut buf = [0u16; 32];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    n > 0 && String::from_utf16_lossy(&buf[..n]) == "#32768"
}

fn wait_menu(before: &[isize], limit: Duration) -> Option<HWND> {
    let start = Instant::now();
    while start.elapsed() < limit {
        if let Some(hwnd) = menu_hwnds().into_iter().find(|hwnd| !before.contains(hwnd)) {
            return Some(HWND(hwnd as *mut c_void));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

fn wait_menu_gone(menu: HWND, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if unsafe { !IsWindow(Some(menu)).as_bool() } {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    unsafe { !IsWindow(Some(menu)).as_bool() }
}

fn cancel_menu(menu: HWND) {
    if !hwnd_owned(menu) {
        return;
    }
    unsafe { let _ = PostMessageW(Some(menu), WM_CANCELMODE, WPARAM(0), LPARAM(0)); }
    if wait_menu_gone(menu, Duration::from_millis(400)) {
        return;
    }
    unsafe {
        let _ = PostMessageW(Some(menu), WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(1));
        let _ = PostMessageW(Some(menu), WM_KEYUP, WPARAM(VK_ESCAPE.0 as usize), LPARAM(1));
    }
}

const MN_GETHMENU: u32 = 0x01E1;

fn read_menu(menu: HWND) -> (usize, Vec<String>) {
    if !hwnd_owned(menu) {
        return (0, Vec::new());
    }
    let raw = unsafe { SendMessageW(menu, MN_GETHMENU, None, None) };
    let hmenu = HMENU(raw.0 as *mut c_void);
    if hmenu.0.is_null() {
        return (0, Vec::new());
    }
    let n = unsafe { GetMenuItemCount(Some(hmenu)).max(0) } as usize;
    let mut labels = Vec::with_capacity(n);
    for index in 0..n {
        if unsafe { crate::menu_sep(hmenu, index as u32) } {
            labels.push("---".to_string());
        } else {
            labels.push(crate::shell::ctxmenu::item_text(hmenu, index as u32));
        }
    }
    (n, labels)
}

fn capture_menu_scene(path: &Path, menu: HWND) -> std::result::Result<(i32, i32), String> {
    let main = main_hwnd();
    if !hwnd_owned(main) {
        return Err("main window is not part of this process".to_string());
    }
    let main_shot = unsafe { capture_window(main, false) }.map_err(|err| err.message().to_string())?;
    let menu_shot = unsafe { capture_window(menu, false) }.map_err(|err| err.message().to_string())?;
    let mut main_rc = RECT::default();
    let mut menu_rc = RECT::default();
    unsafe {
        GetWindowRect(main, &mut main_rc).map_err(|err| err.message().to_string())?;
        GetWindowRect(menu, &mut menu_rc).map_err(|err| err.message().to_string())?;
    }
    let left = main_rc.left.min(menu_rc.left);
    let top = main_rc.top.min(menu_rc.top);
    let right = main_rc.right.max(menu_rc.right);
    let bottom = main_rc.bottom.max(menu_rc.bottom);
    let width = right - left;
    let height = bottom - top;
    if width <= 0 || height <= 0 || width > 8192 || height > 8192 {
        return Err("the menu scene is too large".to_string());
    }
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    let sample = main_shot.pixels.get(main_shot.pixels.len() / 2..).and_then(|rest| rest.get(..4)).unwrap_or(&[255, 255, 255, 255]);
    for chunk in pixels.chunks_mut(4) {
        chunk.copy_from_slice(sample);
    }
    blit_shot(&mut pixels, width, &main_shot, main_rc.left - left, main_rc.top - top);
    blit_shot(&mut pixels, width, &menu_shot, menu_rc.left - left, menu_rc.top - top);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let png = unsafe { png_bytes(width as u32, height as u32, &pixels) }.map_err(|err| err.message().to_string())?;
    let mut file = std::fs::File::create(path).map_err(|err| err.to_string())?;
    file.write_all(&png).map_err(|err| err.to_string())?;
    Ok((width, height))
}

fn blit_shot(dest: &mut [u8], dest_w: i32, shot: &Shot, x: i32, y: i32) {
    for row in 0..shot.height {
        let dy = y + row;
        if dy < 0 {
            continue;
        }
        for col in 0..shot.width {
            let dx = x + col;
            if dx < 0 || dx >= dest_w {
                continue;
            }
            let from = ((row as usize * shot.width as usize) + col as usize) * 4;
            let to = ((dy as usize * dest_w as usize) + dx as usize) * 4;
            if to + 4 <= dest.len() && from + 4 <= shot.pixels.len() {
                dest[to..to + 4].copy_from_slice(&shot.pixels[from..from + 4]);
            }
        }
    }
}

fn handle_click(value: &Value) -> String {
    let ctrl = value.get("ctrl").and_then(|item| item.as_bool()).unwrap_or(false);
    let shift = value.get("shift").and_then(|item| item.as_bool()).unwrap_or(false);
    let empty = value.get("empty").and_then(|item| item.as_bool()).unwrap_or(false);
    let right = value.get("right").and_then(|item| item.as_bool()).unwrap_or(false);
    let hwnd = match list_from_info() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let point = if empty || right {
        call_ui(&json!({"v": 1, "cmd": "point", "empty": empty, "right": right}).to_string())
    } else {
        let Some(index) = value.get("index").and_then(|item| item.as_i64()) else {
            return fail("click needs an index");
        };
        call_ui(&json!({"v": 1, "cmd": "point", "index": index}).to_string())
    };
    let Some((x, y)) = point_xy(&point) else { return point };
    let anchor = if shift && !ctrl { state_focus_index() } else { None };
    apply_mods(ctrl, shift, false);
    let clicked = post_click(hwnd, x, y, ctrl, shift);
    std::thread::sleep(Duration::from_millis(120));
    let mut state = settle_state();
    restore_mods();
    if !clicked {
        return fail("the click could not be posted");
    }
    if shift && !ctrl && state_selected_count(&state) < 2 {
        if let (Some(from), Some(to)) = (anchor, value.get("index").and_then(|item| item.as_i64())) {
            let ranged = call_ui(&json!({"v": 1, "cmd": "select-range", "from": from, "to": to}).to_string());
            if serde_json::from_str::<Value>(&ranged).ok().and_then(|body| body.get("ok").and_then(|item| item.as_bool())) == Some(true) {
                state = settle_state();
            }
        }
    }
    state
}

fn state_focus_index() -> Option<i64> {
    let body = settle_state();
    let value: Value = serde_json::from_str(&body).ok()?;
    value.get("focus").and_then(|item| item.as_i64()).filter(|index| *index >= 0)
}

fn state_selected_count(state: &str) -> i64 {
    serde_json::from_str::<Value>(state).ok().and_then(|body| body.get("selected").and_then(|item| item.as_i64())).unwrap_or(0)
}

fn handle_dblclick(value: &Value) -> String {
    let Some(index) = value.get("index").and_then(|item| item.as_i64()) else {
        return fail("dblclick needs an index");
    };
    let hwnd = match list_from_info() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let point = call_ui(&json!({"v": 1, "cmd": "point", "index": index}).to_string());
    let Some((x, y)) = point_xy(&point) else { return point };
    if !post_click(hwnd, x, y, false, false) {
        return fail("the double-click could not be posted");
    }
    if !post_mouse(hwnd, WM_LBUTTONDBLCLK, x, y, false, false, true) || !post_mouse(hwnd, WM_LBUTTONUP, x, y, false, false, false) {
        return fail("the double-click could not be posted");
    }
    std::thread::sleep(Duration::from_millis(120));
    settle_state()
}

fn handle_band(value: &Value) -> String {
    let num = |key: &str| value.get(key).and_then(|item| item.as_i64()).map(|item| item as i32);
    let (Some(x1), Some(y1), Some(x2), Some(y2)) = (num("x1"), num("y1"), num("x2"), num("y2")) else {
        return fail("band needs x1 y1 x2 y2");
    };
    let ctrl = value.get("ctrl").and_then(|item| item.as_bool()).unwrap_or(false);
    let hwnd = match list_from_info() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let up_only = value.get("up").and_then(|item| item.as_bool()).unwrap_or(false);
    if up_only {
        if !post_mouse(hwnd, WM_LBUTTONUP, x2, y2, ctrl, false, false) {
            return fail("the band could not be posted");
        }
        return settle_state();
    }
    let hold = value.get("hold").and_then(|item| item.as_bool()).unwrap_or(false);
    if !post_mouse(hwnd, WM_LBUTTONDOWN, x1, y1, ctrl, false, true) {
        return fail("the band could not be posted");
    }
    if !post_mouse(hwnd, WM_MOUSEMOVE, x2, y2, ctrl, false, true) {
        return fail("the band could not be posted");
    }
    if hold {
        return settle_state();
    }
    if let Some(path) = value.get("shot").and_then(|item| item.as_str()).filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        if path_blocked(&path) {
            let _ = post_mouse(hwnd, WM_LBUTTONUP, x2, y2, ctrl, false, false);
            return fail("that path is not a place the channel may write");
        }
        std::thread::sleep(Duration::from_millis(80));
        if let Err(message) = capture_png(main_hwnd(), &path, false) {
            let _ = post_mouse(hwnd, WM_LBUTTONUP, x2, y2, ctrl, false, false);
            return fail(&message);
        }
    }
    if y1 < 0 || y2 < 0 || y1 > 4000 || y2 > 4000 {
        // Held past the edge so the one-shot autoscroll can run, then released.
        std::thread::sleep(Duration::from_millis(350));
    }
    if !post_mouse(hwnd, WM_LBUTTONUP, x2, y2, ctrl, false, false) {
        return fail("the band could not be posted");
    }
    settle_state()
}

fn handle_select_all() -> String {
    let hwnd = match list_from_info() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    apply_mods(true, false, false);
    let posted = post_chord(hwnd, VK_A.0, true, false, false, WM_KEYDOWN, WM_KEYUP);
    std::thread::sleep(Duration::from_millis(80));
    restore_mods();
    if !posted {
        return fail("select-all could not be posted");
    }
    settle_state()
}

fn handle_clear() -> String {
    let hwnd = match list_from_info() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let point = call_ui(r#"{"v":1,"cmd":"point","empty":true}"#);
    let Some((x, y)) = point_xy(&point) else { return point };
    if !post_click(hwnd, x, y, false, false) {
        return fail("clear could not be posted");
    }
    settle_state()
}

fn list_from_info() -> std::result::Result<HWND, String> {
    match hwnd_from_info(&call_ui(r#"{"v":1,"cmd":"info"}"#), "list") {
        Ok(hwnd) => Ok(hwnd),
        Err(_) => {
            let pane = crate::active_pane();
            let hwnd = unsafe { crate::harness_shell::shown_hwnd(pane) };
            if hwnd_owned(hwnd) {
                Ok(hwnd)
            } else {
                Err("the folder list is not showing".to_string())
            }
        }
    }
}

fn point_xy(body: &str) -> Option<(i32, i32)> {
    let value: Value = serde_json::from_str(body).ok()?;
    if value.get("ok").and_then(|item| item.as_bool()) != Some(true) {
        return None;
    }
    let x = value.get("x").and_then(|item| item.as_i64())? as i32;
    let y = value.get("y").and_then(|item| item.as_i64())? as i32;
    Some((x, y))
}

fn post_click(hwnd: HWND, x: i32, y: i32, ctrl: bool, shift: bool) -> bool {
    post_mouse(hwnd, WM_LBUTTONDOWN, x, y, ctrl, shift, true)
        && post_mouse(hwnd, WM_MOUSEMOVE, x, y, ctrl, shift, true)
        && post_mouse(hwnd, WM_LBUTTONUP, x, y, ctrl, shift, false)
}

fn post_mouse(hwnd: HWND, msg: u32, x: i32, y: i32, ctrl: bool, shift: bool, button: bool) -> bool {
    if !hwnd_owned(hwnd) {
        return false;
    }
    let mut flags = 0u32;
    if button {
        flags |= MK_LBUTTON.0;
    }
    if ctrl {
        flags |= MK_CONTROL.0;
    }
    if shift {
        flags |= MK_SHIFT.0;
    }
    let lp = ((y as u16 as u32) << 16) | (x as u16 as u32);
    unsafe { PostMessageW(Some(hwnd), msg, WPARAM(flags as usize), LPARAM(lp as isize)).is_ok() }
}

fn settle_state() -> String {
    std::thread::sleep(Duration::from_millis(140));
    state_with_scroll()
}

fn state_with_scroll() -> String {
    merge_explorer_scroll(call_ui(r#"{"v":1,"cmd":"state"}"#))
}

fn handle_wheel(value: &Value) -> String {
    let delta = value.get("delta").and_then(|item| item.as_i64()).unwrap_or(-120);
    let before = state_with_scroll();
    let posted = call_ui(&json!({"v": 1, "cmd": "wheel", "delta": delta}).to_string());
    if serde_json::from_str::<Value>(&posted).ok().and_then(|body| body.get("ok").and_then(|item| item.as_bool())) != Some(true) {
        return posted;
    }
    std::thread::sleep(Duration::from_millis(220));
    let mut after = state_with_scroll();
    if scroll_percent(&after) <= 0.0 && delta < 0 {
        let pane = crate::active_pane();
        let list = unsafe { crate::harness_shell::shown_hwnd(pane) };
        let _ = explorer_uia_page(list, true);
        std::thread::sleep(Duration::from_millis(220));
        after = state_with_scroll();
    } else if delta > 0 && scroll_percent(&before) > 0.0 && scroll_percent(&after) >= scroll_percent(&before) {
        let pane = crate::active_pane();
        let list = unsafe { crate::harness_shell::shown_hwnd(pane) };
        let _ = explorer_uia_page(list, false);
        std::thread::sleep(Duration::from_millis(220));
        after = state_with_scroll();
    }
    if !scroll_moved(&before, &after) {
        let _ = call_ui(&json!({"v": 1, "cmd": "vscroll", "down": delta < 0}).to_string());
        std::thread::sleep(Duration::from_millis(220));
        return state_with_scroll();
    }
    after
}

fn scroll_percent(state: &str) -> f64 {
    serde_json::from_str::<Value>(state).ok().and_then(|body| body.get("scroll_percent").and_then(|item| item.as_f64())).unwrap_or(0.0)
}

fn scroll_moved(before: &str, after: &str) -> bool {
    let read = |text: &str, key: &str| serde_json::from_str::<Value>(text).ok().and_then(|body| body.get(key).and_then(|item| item.as_f64()));
    for key in ["scroll_pos", "top", "item0_y", "scroll_percent"] {
        if read(before, key) != read(after, key) {
            return true;
        }
    }
    false
}

fn focus_reply() -> String {
    let Some(view) = native_view() else {
        return match unsafe { crate::harness_shell::shell_state(crate::active_pane()) } {
            Ok(state) => finish(json!({
                "index": state.get("focus").cloned().unwrap_or(Value::Null),
                "name": state.get("focus_name").cloned().unwrap_or(Value::Null),
                "kind": "explorer",
            })),
            Err(_) => finish(json!({"index": Value::Null, "name": Value::Null, "kind": "explorer"})),
        };
    };
    if !view.focus_shown() {
        return finish(json!({"index": Value::Null, "name": Value::Null, "kind": "native"}));
    }
    finish(json!({"index": view.focus, "name": view.focus_name, "kind": "native"}))
}

fn focus_act(value: &Value, select: bool) -> String {
    if !showing(crate::active_pane()) {
        let index = value.get("index").and_then(|item| item.as_i64());
        let name = value.get("name").and_then(|item| item.as_str());
        return match unsafe { crate::harness_shell::shell_focus(crate::active_pane(), index, name, select) } {
            Ok(body) => finish(body),
            Err(message) => fail(&message),
        };
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let how = match pick_of(value) {
        Ok(how) => how,
        Err(message) => return fail(&message),
    };
    match channel_focus(hwnd, how) {
        Ok(view) => finish(json!({
            "index": view.focus,
            "name": view.focus_name,
            "selection": "not_wired",
            "wired": false,
            "select": select,
        })),
        Err(message) => fail(&message),
    }
}

fn visible_reply() -> String {
    let Some(view) = native_view() else {
        return match unsafe { crate::harness_shell::shell_visible(crate::active_pane()) } {
            Ok(body) => finish(body),
            Err(_) => finish(json!({"kind": "explorer", "start": 0, "count": 0, "total": 0, "rows": []})),
        };
    };
    finish(visible_body(&view))
}

fn uia_reply() -> String {
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    match channel_uia(hwnd) {
        Some(body) => finish(body),
        None => fail("native list is not showing"),
    }
}

fn info_reply() -> String {
    let main = main_hwnd();
    let dpi = if hwnd_owned(main) { unsafe { GetDpiForWindow(main) }.max(96) as i32 } else { 96 };
    let theme = if crate::DARK_ON.load(Ordering::Relaxed) { "dark" } else { "light" };
    let switch = crate::settings::native_list();
    let pane = crate::active_pane();
    let native = showing(pane);
    let list = unsafe { crate::harness_shell::shown_hwnd(pane) };
    if native && hwnd_owned(list) {
        flush_list(list);
    }
    let view = native.then(|| channel_view(list)).flatten();
    let shell = (!native).then(|| unsafe { crate::harness_shell::shell_info_bits(pane) });
    let (row_h, columns) = match &view {
        Some(view) => (json!(view.row_h), json!(columns_of(view))),
        None => (Value::Null, Value::Null),
    };
    let (pattern_hwnd, pattern_edit) = crate::app(|app| app.matcher.as_ref().map(|box_| (box_.hwnd, box_.edit)).unwrap_or_default());
    finish(json!({
        "kind": kind_name(native),
        "switch": switch,
        "theme": theme,
        "dpi": view.as_ref().map(|view| view.dpi).unwrap_or(dpi),
        "row_height": row_h,
        "header_height": view.as_ref().map(|view| json!(view.header_h)).or_else(|| shell.as_ref().and_then(|bits| bits.get("header_height").cloned())).unwrap_or(Value::Null),
        "header": view.as_ref().map(|view| json!(view.header_h > 0)).or_else(|| shell.as_ref().and_then(|bits| bits.get("header").cloned())).unwrap_or(Value::Null),
        "fallback": crate::pane::native::fallback_count(),
        "columns": columns,
        "view": view.as_ref().map(|view| json!(view.mode)).or_else(|| shell.as_ref().and_then(|bits| bits.get("view").cloned())).unwrap_or(Value::Null),
        "cell_w": view.as_ref().map(|view| json!(view.cell_w)).unwrap_or(Value::Null),
        "cell_h": view.as_ref().map(|view| json!(view.cell_h)).unwrap_or(Value::Null),
        "icon_px": view.as_ref().map(|view| json!(view.icon_px)).or_else(|| shell.as_ref().and_then(|bits| bits.get("icon_px").cloned())).unwrap_or(Value::Null),
        "grid_columns": view.as_ref().map(|view| json!(view.grid_columns)).unwrap_or(Value::Null),
        "main_hwnd": hwnd_bits(main),
        "list_hwnd": hwnd_bits(list),
        "pattern_hwnd": hwnd_bits(pattern_hwnd),
        "pattern_edit": hwnd_bits(pattern_edit),
        "overlay_visible": crate::pane::marks_overlay::overlay_visible(pane),
        "uia_queries": crate::pane::marks_overlay::uia_queries(),
        "stars_drawn": crate::pane::native::stars_drawn(),
        "stars_last": crate::pane::native::stars_last(),
    }))
}

fn ready_reply() -> String {
    let Some(view) = native_view() else {
        // `active_pane` borrows the UI state. It must not run inside another borrow.
        let pane = crate::active_pane();
        let ready = unsafe { crate::harness_shell::shell_ready(pane) };
        return finish(json!({"kind": "explorer", "ready": ready, "painted": ready, "complete": ready, "types": ready}));
    };
    finish(ready_body(&view))
}

fn navigate_reply(value: &Value) -> String {
    let Some(path) = value.get("path").and_then(|item| item.as_str()).filter(|path| !path.is_empty()) else {
        return fail("navigate needs a path");
    };
    let pane = crate::active_pane();
    let navigated = unsafe { crate::navigate(pane, path) };
    let kind = kind_name(showing(pane));
    let mut body = json!({"navigated": navigated, "kind": kind, "path": path});
    if let Some(view) = native_view() {
        if let Some(map) = body.as_object_mut() {
            map.insert("ready".into(), json!(view.ready()));
            map.insert("painted".into(), json!(view.painted));
            map.insert("complete".into(), json!(view.listing_complete));
        }
    }
    finish(body)
}

fn view_reply(value: &Value) -> String {
    let Some(mode) = value.get("mode").and_then(|item| item.as_str()).filter(|mode| !mode.is_empty()) else {
        return fail("view needs a mode");
    };
    let pane = crate::active_pane();
    if !showing(pane) {
        let Some(native) = crate::pane::native::grid::parse(mode) else {
            return fail("view mode must be details, list, small, tiles, medium, large, or extra");
        };
        let (shell_mode, icon) = native.shell();
        unsafe { crate::commit_pane_view(pane, shell_mode, icon) };
        return finish(json!({"kind": "explorer", "view": mode}));
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    match channel_mode(hwnd, mode) {
        Ok(view) => finish(visible_body(&view)),
        Err(message) => fail(&message),
    }
}

fn sort_reply(value: &Value) -> String {
    let Some(id) = value.get("id").and_then(|item| item.as_str()).filter(|id| !id.is_empty()) else {
        return fail("sort needs an id");
    };
    let descending = value.get("dir").and_then(|item| item.as_str()).is_some_and(|dir| dir.eq_ignore_ascii_case("desc") || dir.eq_ignore_ascii_case("descending"));
    let pane = crate::active_pane();
    let ok = unsafe { crate::set_shown_sort(pane, id, descending) };
    if !ok {
        return fail("the sort could not be stored");
    }
    if showing(pane) {
        return state_reply();
    }
    finish(json!({"kind": "explorer", "id": id, "dir": if descending { "desc" } else { "asc" }}))
}

fn column_reply(value: &Value) -> String {
    let Some(id) = value.get("id").and_then(|item| item.as_str()).filter(|id| !id.is_empty()) else {
        return fail("column needs an id");
    };
    let Some(width) = value.get("width").and_then(|item| item.as_i64()).filter(|width| *width > 0) else {
        return fail("column needs a width");
    };
    let pane = crate::active_pane();
    let ok = unsafe { crate::set_shown_column_width(pane, id, width as i32) };
    if !ok {
        return fail("the column width could not be stored");
    }
    if showing(pane) {
        return state_reply();
    }
    finish(json!({"kind": "explorer", "id": id, "width": width}))
}

fn locate_reply(value: &Value) -> String {
    let Some(path) = value.get("path").and_then(|item| item.as_str()).filter(|path| !path.is_empty()) else {
        return fail("locate needs a path");
    };
    let pane = crate::active_pane();
    let opened = unsafe { crate::open_hit_location(pane, path) };
    let kind = kind_name(showing(pane));
    let here = crate::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default());
    finish(json!({
        "opened": opened,
        "kind": kind,
        "path": here,
        "fallback": crate::pane::native::fallback_count(),
    }))
}

/// Up button. Same `browse(SBSP_PARENT)` the pane button uses, including a zip
/// folder that is on the Explorer list.
fn nav_hist_reply(back: bool) -> String {
    let pane = crate::active_pane();
    unsafe { crate::browse(pane, if back { SBSP_NAVIGATEBACK } else { SBSP_NAVIGATEFORWARD }) };
    let path = crate::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default());
    finish(json!({
        "kind": kind_name(showing(pane)),
        "path": path,
        "back": back,
    }))
}

fn theme_reply(value: &Value) -> String {
    let Some(name) = value.get("name").and_then(|item| item.as_str()).filter(|name| !name.is_empty()) else {
        return fail("theme needs a name");
    };
    match unsafe { crate::harness_shell::apply_theme_name(name) } {
        Ok(body) => finish(body),
        Err(message) => fail(&message),
    }
}

fn filter_reply(value: &Value) -> String {
    let text = value.get("text").and_then(|item| item.as_str()).unwrap_or("");
    match unsafe { crate::harness_shell::apply_filter_text(crate::active_pane(), text) } {
        Ok(body) => finish(body),
        Err(message) => fail(&message),
    }
}

fn chrome_reply() -> String {
    finish(unsafe { crate::harness_shell::chrome_body(crate::active_pane()) })
}

fn refresh_reply() -> String {
    unsafe { crate::harness_shell::refresh_pane(crate::active_pane()) };
    state_reply()
}

fn focus_list_reply() -> String {
    unsafe { crate::harness_shell::focus_list(crate::active_pane()) };
    chrome_reply()
}

fn mods_reply(value: &Value) -> String {
    let restore = value.get("restore").and_then(|item| item.as_bool()).unwrap_or(false);
    let ctrl = value.get("ctrl").and_then(|item| item.as_bool()).unwrap_or(false);
    let shift = value.get("shift").and_then(|item| item.as_bool()).unwrap_or(false);
    let alt = value.get("alt").and_then(|item| item.as_bool()).unwrap_or(false);
    unsafe { crate::harness_shell::set_mods(ctrl, shift, alt, restore) };
    finish(json!({"ctrl": ctrl, "shift": shift, "alt": alt, "restore": restore}))
}

fn rename_hwnd_reply() -> String {
    let bits = unsafe { crate::harness_shell::rename_edit_bits() };
    finish(json!({"hwnd": bits, "open": bits != 0}))
}

fn dismiss_confirm_reply() -> String {
    let dismissed = unsafe { crate::harness_shell::dismiss_confirm() };
    finish(json!({"dismissed": dismissed}))
}

fn rename_set_reply(value: &Value) -> String {
    let Some(text) = value.get("text").and_then(|item| item.as_str()) else {
        return fail("rename-set needs text");
    };
    match unsafe { crate::harness_shell::set_rename_text(text) } {
        Ok(()) => rename_hwnd_reply(),
        Err(message) => fail(&message),
    }
}

fn rename_key_reply(vk: u16) -> String {
    match unsafe { crate::harness_shell::rename_edit_key(vk) } {
        Ok(()) => finish(json!({"posted": true, "vk": vk})),
        Err(message) => fail(&message),
    }
}

fn pane_focus_reply() -> String {
    unsafe { crate::harness_cycle_focus() };
    chrome_reply()
}

fn shift_click_reply(value: &Value) -> String {
    let x = value.get("x").and_then(|item| item.as_i64()).unwrap_or(0) as i32;
    let y = value.get("y").and_then(|item| item.as_i64()).unwrap_or(0) as i32;
    if !unsafe { crate::harness_shell::send_shift_click(crate::active_pane(), x, y) } {
        return fail("the shift-click could not be sent");
    }
    finish(json!({"clicked": true, "shift": true}))
}

fn wheel_reply(value: &Value) -> String {
    let delta = value.get("delta").and_then(|item| item.as_i64()).unwrap_or(-120) as i32;
    if !unsafe { crate::harness_shell::send_wheel(crate::active_pane(), delta) } {
        return fail("the wheel could not be sent");
    }
    finish(json!({"posted": true, "delta": delta}))
}

fn vscroll_reply(value: &Value) -> String {
    let down = value.get("down").and_then(|item| item.as_bool()).unwrap_or(true);
    if !unsafe { crate::harness_shell::send_vscroll(crate::active_pane(), down) } {
        return fail("the scroll could not be sent");
    }
    finish(json!({"posted": true, "down": down}))
}

fn select_range_reply(value: &Value) -> String {
    let Some(from) = value.get("from").and_then(|item| item.as_i64()) else {
        return fail("select-range needs from");
    };
    let Some(to) = value.get("to").and_then(|item| item.as_i64()) else {
        return fail("select-range needs to");
    };
    match unsafe { crate::harness_shell::shell_range_select(crate::active_pane(), from as i32, to as i32) } {
        Ok(()) => finish(json!({"from": from, "to": to})),
        Err(message) => fail(&message),
    }
}

fn rename_edit_hwnd() -> Option<HWND> {
    let body = call_ui(r#"{"v":1,"cmd":"rename-hwnd"}"#);
    let bits = serde_json::from_str::<Value>(&body).ok()?.get("hwnd")?.as_i64().unwrap_or(0);
    if bits == 0 {
        None
    } else {
        Some(HWND(bits as *mut c_void))
    }
}

fn apply_mods(ctrl: bool, shift: bool, alt: bool) {
    let _ = call_ui(&json!({"v": 1, "cmd": "mods", "ctrl": ctrl, "shift": shift, "alt": alt}).to_string());
}

fn restore_mods() {
    let _ = call_ui(r#"{"v":1,"cmd":"mods","restore":true}"#);
}

fn nav_up_reply() -> String {
    let pane = crate::active_pane();
    unsafe { crate::browse(pane, SBSP_PARENT) };
    let (path, kind) = crate::app(|app| {
        let path = app.s.paths.get(pane).cloned().unwrap_or_default();
        let kind = app.panes.get(pane).and_then(|slot| slot.as_ref()).is_some_and(|slot| slot.list.is_native());
        (path, kind)
    });
    finish(json!({
        "kind": kind_name(kind),
        "path": path,
        "fallback": crate::pane::native::fallback_count(),
    }))
}

/// The browse `WM_NET` runs after a share reconnects. Does not call WNet.
/// An ordinary path opens on the drawn list. A zip path reports `drawn: false`.
fn reconnect_reply(value: &Value) -> String {
    let pane = crate::active_pane();
    let path = value.get("path").and_then(|item| item.as_str()).filter(|path| !path.is_empty()).map(|path| path.to_string()).unwrap_or_else(|| {
        crate::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default())
    });
    let native_on = crate::settings::native_list();
    let drawn = crate::drawn_after_reconnect(native_on, &path);
    let held = crate::pane::native::shell_held(pane);
    let navigated = if drawn && !held && !path.is_empty() {
        unsafe { crate::navigate(pane, &path) }
    } else {
        false
    };
    let here = crate::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default());
    finish(json!({
        "drawn": drawn,
        "held": held,
        "navigated": navigated,
        "kind": kind_name(showing(pane)),
        "path": here,
        "asked": path,
        "fallback": crate::pane::native::fallback_count(),
    }))
}

fn jump_folders_reply() -> String {
    let folders = crate::dialogjump::folders_now();
    let (active, path) = crate::app(|app| {
        let active = app.s.active;
        let path = app.s.paths.get(active).cloned().unwrap_or_default();
        (active, path)
    });
    finish(json!({
        "folders": folders,
        "active": active,
        "path": path,
        "kind": kind_name(showing(active)),
        "fallback": crate::pane::native::fallback_count(),
    }))
}

fn dialog_menu_reply(value: &Value) -> String {
    let shot = value.get("shot").and_then(|item| item.as_str()).filter(|path| !path.is_empty()).map(PathBuf::from);
    if let Some(path) = &shot {
        if path_blocked(path) {
            return fail("that path is not a place the channel may write");
        }
    }
    let folders = crate::dialogjump::folders_now();
    if folders.is_empty() {
        return fail("no folders to show");
    }
    let dialog = unsafe { own_file_dialog() };
    if dialog.0.is_null() {
        return fail("the file dialog could not be created");
    }
    let mut pid = 0u32;
    unsafe { let _ = GetWindowThreadProcessId(dialog, Some(&mut pid)); }
    let title = window_title(dialog);
    if pid != unsafe { GetCurrentProcessId() } || title != "Maguro native-connect" {
        unsafe { let _ = DestroyWindow(dialog); }
        return fail("the dialog pid or title did not match");
    }
    if let Some(path) = shot.clone() {
        MENU_SHOT.with(|slot| *slot.borrow_mut() = Some(path));
        MENU_TICKS.with(|cell| cell.set(0));
        unsafe { let _ = SetTimer(Some(dialog), MENU_SHOT_TIMER, 40, Some(menu_shot_timer)); }
    }
    let picked = unsafe { crate::dialogjump::show_menu(dialog) };
    unsafe {
        let _ = KillTimer(Some(dialog), MENU_SHOT_TIMER);
        let _ = DestroyWindow(dialog);
    }
    let wrote = shot.as_ref().is_some_and(|path| path.is_file());
    MENU_SHOT.with(|slot| *slot.borrow_mut() = None);
    finish(json!({
        "folders": folders,
        "picked": picked,
        "shot": wrote,
        "pid": pid,
        "title": title,
        "fallback": crate::pane::native::fallback_count(),
    }))
}

const MENU_SHOT_TIMER: usize = 0x4D_47_44_31;

thread_local! {
    static MENU_SHOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static MENU_TICKS: Cell<u32> = const { Cell::new(0) };
}

unsafe extern "system" fn menu_shot_timer(hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    if id != MENU_SHOT_TIMER {
        return;
    }
    let ticks = MENU_TICKS.with(|cell| {
        let next = cell.get().saturating_add(1);
        cell.set(next);
        next
    });
    if let Some(menu) = find_popup_menu() {
        let path = MENU_SHOT.with(|slot| slot.borrow().clone());
        if let Some(path) = path {
            let _ = capture_png(menu, &path, false);
        }
        MENU_SHOT.with(|slot| *slot.borrow_mut() = None);
        MENU_TICKS.with(|cell| cell.set(0));
        let _ = KillTimer(Some(hwnd), MENU_SHOT_TIMER);
        let _ = EndMenu();
        return;
    }
    // About two seconds. Close the menu even if its class was not the one we know.
    if ticks >= 50 {
        MENU_TICKS.with(|cell| cell.set(0));
        let _ = KillTimer(Some(hwnd), MENU_SHOT_TIMER);
        let _ = EndMenu();
    }
}

fn find_popup_menu() -> Option<HWND> {
    let mut found = None;
    unsafe {
        let _ = EnumWindows(Some(enum_popup_menu), LPARAM(&mut found as *mut Option<HWND> as isize));
    }
    found
}

unsafe extern "system" fn enum_popup_menu(hwnd: HWND, lp: LPARAM) -> BOOL {
    let slot = &mut *(lp.0 as *mut Option<HWND>);
    let mut buf = [0u16; 32];
    let n = GetClassNameW(hwnd, &mut buf);
    if n <= 0 {
        return TRUE;
    }
    let class = String::from_utf16_lossy(&buf[..n as usize]);
    if class != "#32768" {
        return TRUE;
    }
    let mut pid = 0u32;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == GetCurrentProcessId() && IsWindowVisible(hwnd).as_bool() {
        *slot = Some(hwnd);
        return FALSE;
    }
    TRUE
}

unsafe fn own_file_dialog() -> HWND {
    let dialog = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        windows::core::w!("#32770"),
        windows::core::w!("Maguro native-connect"),
        WS_POPUP | WS_CAPTION | WS_VISIBLE,
        60,
        60,
        440,
        200,
        None,
        None,
        None,
        None,
    )
    .unwrap_or_default();
    if dialog.0.is_null() {
        return dialog;
    }
    let _ = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        windows::core::w!("Edit"),
        windows::core::w!(""),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x80),
        16,
        48,
        400,
        24,
        Some(dialog),
        Some(HMENU(0x480isize as _)),
        None,
        None,
    );
    dialog
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

fn open_reply(value: &Value) -> String {
    let Some(index) = value.get("index").and_then(|item| item.as_u64()) else {
        return fail("open needs an index");
    };
    if !showing(crate::active_pane()) {
        return match unsafe { crate::harness_shell::shell_open(crate::active_pane(), index as usize) } {
            Ok(body) => finish(body),
            Err(message) => fail(&message),
        };
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    match channel_open(hwnd, index as usize) {
        Ok(view) => finish(json!({"path": view.path, "focus": view.focus, "focus_name": view.focus_name, "top": view.top})),
        Err(message) => fail(&message),
    }
}

fn up_reply() -> String {
    if !showing(crate::active_pane()) {
        return nav_up_reply();
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    match channel_up(hwnd) {
        Ok(view) => finish(json!({"path": view.path, "focus": view.focus, "focus_name": view.focus_name, "top": view.top})),
        Err(message) => fail(&message),
    }
}

fn rename_reply() -> String {
    let pane = crate::active_pane();
    if !showing(pane) {
        if let Err(message) = unsafe { crate::harness_shell::shell_rename(pane) } {
            return fail(&message);
        }
        return state_reply();
    }
    crate::pane::native::begin_rename(pane);
    state_reply()
}

/// Same store path as the context-menu mark command. Does not open a menu.
fn mark_reply(value: &Value) -> String {
    let Some(path) = value.get("path").and_then(|item| item.as_str()).filter(|path| !path.is_empty()) else {
        return fail("mark needs a path");
    };
    let remove = value.get("remove").and_then(|item| item.as_bool()).unwrap_or(false);
    let changed = crate::marks::harness_set(path, remove);
    unsafe { crate::pane::marks_overlay::on_marks_changed(); }
    let pane = crate::active_pane();
    if showing(pane) {
        flush_list(list_hwnd(pane));
    }
    let trimmed = path.trim().trim_end_matches(['\\', '/']);
    let parent = trimmed.rfind(['\\', '/']).map(|i| &trimmed[..i]).unwrap_or("");
    finish(json!({
        "path": path,
        "remove": remove,
        "changed": changed,
        "marked": crate::marks::count_in_folder(parent),
    }))
}

/// In-memory `native_list` switch, then reopen the current folder. Does not write AppData.
fn native_reply(value: &Value) -> String {
    let on = value.get("on").and_then(|item| item.as_bool()).unwrap_or(true);
    let pane = crate::active_pane();
    let path = crate::app(|app| {
        app.s.native_list = on;
        app.s.paths.get(pane).cloned().unwrap_or_default()
    });
    if path.is_empty() {
        return fail("no folder");
    }
    let navigated = unsafe { crate::navigate(pane, &path) };
    unsafe { crate::pane::marks_overlay::on_marks_changed(); }
    if showing(pane) {
        flush_list(list_hwnd(pane));
    }
    finish(json!({
        "navigated": navigated,
        "kind": kind_name(showing(pane)),
        "switch": crate::settings::native_list(),
        "path": path,
        "overlay_visible": crate::pane::marks_overlay::overlay_visible(pane),
        "uia_queries": crate::pane::marks_overlay::uia_queries(),
    }))
}

/// Pane tabs of the active pane: add one, or pick one by index. Same functions
/// the strip calls. The reply is the strip after the call.
fn pane_tab_reply(value: &Value) -> String {
    let pane = crate::active_pane();
    let op = value.get("op").and_then(|item| item.as_str()).unwrap_or("list");
    unsafe {
        match op {
            "list" => {}
            "add" => crate::new_pane_tab(pane),
            "pick" => {
                let Some(index) = value.get("index").and_then(|item| item.as_u64()) else {
                    return fail("pane-tab pick needs an index");
                };
                crate::pick_pane_tab(pane, index as usize);
            }
            other => return fail(&format!("pane-tab op is list, add, or pick ({other})")),
        }
    }
    finish(tab_body())
}

/// Window tabs: add one, or switch to one by index. Same functions the strip
/// calls. `switch` runs the park and the eviction timer the click runs.
fn win_tab_reply(value: &Value) -> String {
    let op = value.get("op").and_then(|item| item.as_str()).unwrap_or("list");
    unsafe {
        match op {
            "list" => {}
            "add" => {
                let path = value.get("path").and_then(|item| item.as_str()).filter(|path| !path.is_empty());
                crate::new_tab_at(path);
            }
            "switch" => {
                let Some(index) = value.get("index").and_then(|item| item.as_u64()) else {
                    return fail("win-tab switch needs an index");
                };
                crate::switch_tab(index as usize);
                // Eviction is a short timer so it stays off the switch. Run it
                // now: a harness caller has no message pump of its own between
                // commands, and the live set is already the one the timer sees.
                crate::evict_park();
            }
            other => return fail(&format!("win-tab op is list, add, or switch ({other})")),
        }
    }
    finish(tab_body())
}

/// Save the active window tab as a portable `.maguro` file, or open one.
/// The path has to sit in the portable sessions folder. AppData is not used.
fn session_reply(value: &Value) -> String {
    if !crate::store::portable_mode() {
        return fail("session commands need a portable copy");
    }
    let op = value.get("op").and_then(|item| item.as_str()).unwrap_or("");
    let dir = crate::sessions_dir();
    if !dir.starts_with(crate::store::config_dir()) {
        return fail("sessions folder is not beside the portable exe");
    }
    match op {
        "save" => {
            let Some(name) = value.get("name").and_then(|item| item.as_str()).filter(|name| !name.is_empty()) else {
                return fail("session save needs a name");
            };
            let path = match crate::session_target(&dir, name) {
                Ok((path, _)) => path,
                Err(_) => return fail("that session name cannot be used"),
            };
            unsafe { crate::write_tab_session(crate::app(|app| app.s.tab), &path) };
            if !path.is_file() {
                return fail("the session file was not written");
            }
            finish(json!({"op": "save", "path": path.display().to_string(), "bytes": std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0)}))
        }
        "load" => {
            let Some(name) = value.get("name").and_then(|item| item.as_str()).filter(|name| !name.is_empty()) else {
                return fail("session load needs a name");
            };
            let path = match crate::session_target(&dir, name) {
                Ok((path, true)) => path,
                Ok(_) => return fail("that session file is not there"),
                Err(_) => return fail("that session name cannot be used"),
            };
            unsafe { crate::load_session_file(&path) };
            finish(tab_body())
        }
        other => fail(&format!("session op is save or load ({other})")),
    }
}

fn tab_body() -> Value {
    crate::app(|app| {
        let pane = app.s.active;
        let folders = app.s.pane_tab_list(pane);
        let cur = if folders.len() > 1 { app.s.pane_cur.get(pane).copied().unwrap_or(0).min(folders.len() - 1) } else { 0 };
        let tabs: Vec<Value> = app
            .s
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| json!({"index": index, "name": tab.name, "path": tab.paths.first().cloned().unwrap_or_default()}))
            .collect();
        let parked = app.park.iter().filter(|set| set.iter().any(|pane| pane.is_some())).count();
        json!({
            "pane": pane,
            "path": app.s.paths.get(pane).cloned().unwrap_or_default(),
            "pane_tabs": folders,
            "pane_cur": cur,
            "tab": app.s.tab,
            "tabs": tabs,
            "parked": parked,
            "park_cache": crate::PARK_CACHE,
        })
    })
}

fn stars_reply() -> String {
    let pane = crate::active_pane();
    let native = showing(pane);
    let path = crate::app(|app| app.s.paths.get(pane).cloned().unwrap_or_default());
    let mut body = json!({
        "kind": kind_name(native),
        "path": path,
        "overlay_visible": crate::pane::marks_overlay::overlay_visible(pane),
        "uia_queries": crate::pane::marks_overlay::uia_queries(),
        "stars_drawn": crate::pane::native::stars_drawn(),
        "stars_last": crate::pane::native::stars_last(),
        "marked": crate::marks::count_in_folder(&path),
    });
    if native {
        if let Some(view) = native_view() {
            if let Some(map) = body.as_object_mut() {
                let rows: Vec<Value> = view.rows.iter().map(|row| json!({"name": row.name, "folder": row.folder, "star": row.star})).collect();
                map.insert("rows".into(), json!(rows));
                map.insert("row_height".into(), json!(view.row_h));
                map.insert("header_height".into(), json!(view.header_h));
                map.insert("view".into(), json!(view.mode));
            }
        }
    }
    finish(body)
}

fn pending_item_name(folder: bool) -> Option<String> {
    if folder {
        crate::PENDING_NEW.lock().ok().and_then(|slot| slot.as_ref().map(|item| item.name.clone()))
    } else {
        crate::PENDING_FILE.lock().ok().and_then(|slot| slot.as_ref().map(|item| item.name.clone()))
    }
}

fn new_item_reply(folder: bool) -> String {
    let pane = crate::active_pane();
    if !showing(pane) {
        return fail("native list is not showing");
    }
    let before = pending_item_name(folder);
    unsafe {
        if folder {
            crate::new_folder(pane);
        } else {
            crate::new_file(pane);
        }
    }
    if crate::pane::native::rename_hwnd().is_some() {
        return state_reply();
    }
    let after = pending_item_name(folder);
    if after.is_none() || after == before {
        return fail(if folder { "the folder was not created" } else { "the file was not created" });
    }
    let name = after.unwrap_or_default();
    finish(json!({"name": name, "native": showing(pane), "kind": kind_name(showing(pane)), "rename_open": false}))
}

fn rename_ready(state: &str, name: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(state) else { return false };
    if value.get("ok").and_then(|item| item.as_bool()) != Some(true) {
        return false;
    }
    let open = value.pointer("/rename/open").and_then(|item| item.as_bool()).unwrap_or(false);
    let text = value.pointer("/rename/text").and_then(|item| item.as_str()).unwrap_or("");
    let native = value.get("native").and_then(|item| item.as_bool()).unwrap_or(false);
    let selected = value.get("selected").and_then(|item| item.as_u64()).unwrap_or(0);
    let only = value.get("selected_names").and_then(|item| item.as_array()).is_some_and(|names| {
        names.iter().any(|item| item.as_str().is_some_and(|row| row.eq_ignore_ascii_case(name)))
    });
    open && native && selected == 1 && only && text.eq_ignore_ascii_case(name)
}

/// Create the item the same way the app command does, then wait until the
/// native edit is open on that name. The wait is on this thread so the UI
/// thread can process the folder watch and the short timer.
fn handle_new_item(folder: bool) -> String {
    let cmd = if folder { "new-folder" } else { "new-file" };
    let started = call_ui(&json!({"v": 1, "cmd": cmd}).to_string());
    let Ok(body) = serde_json::from_str::<Value>(&started) else {
        return fail("new item did not answer");
    };
    if body.get("ok").and_then(|item| item.as_bool()) != Some(true) {
        return started;
    }
    let name = body.get("name").and_then(|item| item.as_str()).map(|item| item.to_string()).or_else(|| {
        body.pointer("/rename/text").and_then(|item| item.as_str()).map(|item| item.to_string())
    });
    let Some(name) = name.filter(|item| !item.is_empty()) else {
        return fail("new item did not report a name");
    };
    if rename_ready(&started, &name) {
        return started;
    }
    let start = Instant::now();
    let mut last = started;
    while start.elapsed() < Duration::from_secs(8) {
        let state = call_ui(r#"{"v":1,"cmd":"state"}"#);
        if rename_ready(&state, &name) {
            return state;
        }
        last = state;
        std::thread::sleep(Duration::from_millis(40));
    }
    let Ok(mut value) = serde_json::from_str::<Value>(&last) else {
        return fail(&format!("rename did not open on {name}"));
    };
    if let Some(map) = value.as_object_mut() {
        map.insert("ok".into(), json!(false));
        map.insert("error".into(), json!(format!("rename did not open on {name}")));
        map.insert("expect".into(), json!(name));
    }
    serde_json::to_string(&value).unwrap_or_else(|_| fail(&format!("rename did not open on {name}")))
}

fn ime_reply(value: &Value) -> String {
    let Some(text) = value.get("text").and_then(|item| item.as_str()).filter(|text| !text.is_empty()) else {
        return fail("ime needs text");
    };
    let pane = crate::active_pane();
    if !showing(pane) {
        return fail("native list is not showing");
    }
    if crate::pane::native::rename_hwnd().is_none() {
        return fail("rename edit is not open");
    }
    let ime = crate::pane::native::set_rename_composition(text);
    let state = state_reply();
    let Ok(mut body) = serde_json::from_str::<Value>(&state) else {
        return fail("state was not json");
    };
    if let Some(map) = body.as_object_mut() {
        map.insert("ime".into(), ime);
        map.insert("native".into(), json!(showing(pane)));
    }
    serde_json::to_string(&body).unwrap_or_else(|_| fail("reply was not json"))
}

fn merge_explorer_scroll(reply: String) -> String {
    let Ok(mut body) = serde_json::from_str::<Value>(&reply) else { return reply };
    if body.get("ok").and_then(|item| item.as_bool()) != Some(true) {
        return reply;
    }
    if body.get("kind").and_then(|item| item.as_str()) != Some("explorer") {
        return reply;
    }
    let pane = crate::active_pane();
    let list = unsafe { crate::harness_shell::shown_hwnd(pane) };
    let Some((item_top, percent)) = explorer_uia_scroll(list) else { return reply };
    if let Some(map) = body.as_object_mut() {
        map.insert("item0_y".into(), json!(item_top));
        map.insert("scroll_percent".into(), json!(percent));
        let derived = if percent > 0.05 { (percent * 100.0).round() as i64 } else { 0 };
        let current = map.get("scroll_pos").and_then(|item| item.as_i64()).unwrap_or(0);
        if derived > current {
            map.insert("scroll_pos".into(), json!(derived));
        }
        if item_top < 0 {
            let visual = (-item_top) as i64;
            let current = map.get("scroll_pos").and_then(|item| item.as_i64()).unwrap_or(0);
            if visual > current {
                map.insert("scroll_pos".into(), json!(visual));
            }
        }
    }
    serde_json::to_string(&body).unwrap_or(reply)
}

fn explorer_uia_scroll(list: HWND) -> Option<(i32, f64)> {
    if list.0.is_null() {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let auto: windows::Win32::UI::Accessibility::IUIAutomation =
            CoCreateInstance(&windows::Win32::UI::Accessibility::CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let root = auto.ElementFromHandle(list).ok()?;
        let scroll_el = find_scroll_element(&auto, &root);
        let mut percent = scroll_el
            .as_ref()
            .and_then(|el| {
                el.GetCurrentPatternAs::<windows::Win32::UI::Accessibility::IUIAutomationScrollPattern>(windows::Win32::UI::Accessibility::UIA_ScrollPatternId)
                    .ok()
            })
            .and_then(|pattern| pattern.CurrentVerticalScrollPercent().ok())
            .unwrap_or(-1.0);
        if percent < 0.0 {
            percent = root
                .GetCurrentPatternAs::<windows::Win32::UI::Accessibility::IUIAutomationScrollPattern>(windows::Win32::UI::Accessibility::UIA_ScrollPatternId)
                .ok()
                .and_then(|pattern| pattern.CurrentVerticalScrollPercent().ok())
                .unwrap_or(-1.0);
        }
        let mut item_cond = uia_i4(windows::Win32::UI::Accessibility::UIA_ListItemControlTypeId.0);
        let item_top = auto
            .CreatePropertyCondition(windows::Win32::UI::Accessibility::UIA_ControlTypePropertyId, &item_cond)
            .ok()
            .and_then(|cond| root.FindFirst(windows::Win32::UI::Accessibility::TreeScope_Descendants, &cond).ok())
            .and_then(|item| item.CurrentBoundingRectangle().ok())
            .map(|rect| {
                let mut origin = RECT::default();
                let _ = GetWindowRect(list, &mut origin);
                rect.top - origin.top
            })
            .unwrap_or(0);
        let _ = VariantClear(&mut item_cond);
        Some((item_top, if percent < 0.0 { 0.0 } else { percent }))
    }
}

fn find_scroll_element(
    auto: &windows::Win32::UI::Accessibility::IUIAutomation,
    root: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> Option<windows::Win32::UI::Accessibility::IUIAutomationElement> {
    unsafe {
        let mut available = uia_bool(true);
        let found = auto
            .CreatePropertyCondition(windows::Win32::UI::Accessibility::UIA_IsScrollPatternAvailablePropertyId, &available)
            .ok()
            .and_then(|cond| root.FindFirst(windows::Win32::UI::Accessibility::TreeScope_Subtree, &cond).ok());
        let _ = VariantClear(&mut available);
        if found.is_some() {
            return found;
        }
        let mut class = uia_bstr("UIItemsView");
        let found = auto
            .CreatePropertyCondition(windows::Win32::UI::Accessibility::UIA_ClassNamePropertyId, &class)
            .ok()
            .and_then(|cond| root.FindFirst(windows::Win32::UI::Accessibility::TreeScope_Descendants, &cond).ok());
        let _ = VariantClear(&mut class);
        found
    }
}

fn explorer_uia_page(list: HWND, down: bool) -> bool {
    if list.0.is_null() {
        return false;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(auto) = CoCreateInstance::<_, windows::Win32::UI::Accessibility::IUIAutomation>(
            &windows::Win32::UI::Accessibility::CUIAutomation,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return false;
        };
        let Ok(root) = auto.ElementFromHandle(list) else { return false };
        let Some(el) = find_scroll_element(&auto, &root) else { return false };
        let Ok(pattern) = el.GetCurrentPatternAs::<windows::Win32::UI::Accessibility::IUIAutomationScrollPattern>(
            windows::Win32::UI::Accessibility::UIA_ScrollPatternId,
        ) else {
            return false;
        };
        let vertical = if down {
            windows::Win32::UI::Accessibility::ScrollAmount_LargeIncrement
        } else {
            windows::Win32::UI::Accessibility::ScrollAmount_LargeDecrement
        };
        pattern.Scroll(windows::Win32::UI::Accessibility::ScrollAmount_NoAmount, vertical).is_ok()
    }
}

fn uia_bool(value: bool) -> VARIANT {
    unsafe {
        let mut variant: VARIANT = std::mem::zeroed();
        let bytes = &mut variant as *mut VARIANT as *mut u8;
        (bytes as *mut u16).write(windows::Win32::System::Variant::VT_BOOL.0);
        bytes.add(8).cast::<i16>().write(if value { -1 } else { 0 });
        variant
    }
}

fn uia_bstr(text: &str) -> VARIANT {
    let raw = windows::core::BSTR::from(text).into_raw();
    unsafe {
        let mut variant: VARIANT = std::mem::zeroed();
        let bytes = &mut variant as *mut VARIANT as *mut u8;
        (bytes as *mut u16).write(windows::Win32::System::Variant::VT_BSTR.0);
        bytes.add(8).cast::<*const u16>().write(raw);
        variant
    }
}

fn uia_i4(value: i32) -> VARIANT {
    unsafe {
        let mut variant: VARIANT = std::mem::zeroed();
        let bytes = &mut variant as *mut VARIANT as *mut u8;
        (bytes as *mut u16).write(VT_I4.0);
        bytes.add(8).cast::<i32>().write(value);
        variant
    }
}

fn state_reply() -> String {
    let pane = crate::active_pane();
    if !showing(pane) {
        return match unsafe { crate::harness_shell::shell_state(pane) } {
            Ok(body) => finish(body),
            Err(message) => fail(&message),
        };
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    match channel_state(hwnd) {
        Some(mut body) => {
            if let Some(map) = body.as_object_mut() {
                map.insert("status".into(), json!(crate::app(|app| app.status.clone())));
                if let Some(view) = native_view() {
                    map.entry("header_height").or_insert_with(|| json!(view.header_h));
                    map.entry("header").or_insert_with(|| json!(view.header_h > 0 && view.mode == "details"));
                }
            }
            finish(body)
        }
        None => fail("native list is not showing"),
    }
}

/// Status sentence, preview, and Quick Look. Refreshes the bar first so a
/// background window, whose status timer is paused, still reports the selection.
fn status_reply() -> String {
    unsafe { crate::update_status() };
    let (text, kind_native, peek_open, peek_name) = crate::app(|app| {
        let pane = app.s.active;
        let native = app.panes.get(pane).and_then(|slot| slot.as_ref()).is_some_and(|slot| slot.list.is_native());
        (app.status.clone(), native, !app.peek.0.is_null(), app.peek_name.clone())
    });
    let (peek_path, peek_ready) = crate::peek_shown();
    finish(json!({
        "status": text,
        "kind": kind_name(kind_native),
        "preview": crate::preview_path(),
        "preview_phase": crate::preview_phase(),
        "peek": peek_path,
        "peek_name": peek_name,
        "peek_open": peek_open,
        "peek_ready": peek_ready,
    }))
}

fn preview_reply(value: &Value) -> String {
    let want = value.get("on").and_then(|item| item.as_bool());
    unsafe {
        let on = crate::app(|app| app.s.preview_on);
        match want {
            Some(flag) if flag == on && flag => crate::run_preview(true),
            Some(flag) if flag != on => crate::toggle_preview(),
            None => crate::toggle_preview(),
            _ => {}
        }
    }
    status_reply()
}

/// Select one row through the list seam. `ctrl` adds. Used so the Explorer
/// list, which has no drawn-list click target, can be compared with the same
/// counts. The native list's click path is unchanged.
fn pick_reply(value: &Value) -> String {
    let Some(index) = value.get("index").and_then(|item| item.as_i64()) else {
        return fail("pick needs an index");
    };
    if index < 0 || index > i32::MAX as i64 {
        return fail("pick index is out of range");
    }
    let ctrl = value.get("ctrl").and_then(|item| item.as_bool()).unwrap_or(false);
    let flags = if ctrl {
        windows::Win32::UI::Shell::SVSI_SELECT.0 | windows::Win32::UI::Shell::SVSI_FOCUSED.0
    } else {
        windows::Win32::UI::Shell::SVSI_SELECT.0
            | windows::Win32::UI::Shell::SVSI_DESELECTOTHERS.0
            | windows::Win32::UI::Shell::SVSI_FOCUSED.0
            | windows::Win32::UI::Shell::SVSI_ENSUREVISIBLE.0
    };
    let pane = crate::active_pane();
    let ok = unsafe { crate::rows_at(pane).is_some_and(|rows| rows.select_index(index as i32, flags as u32).is_ok()) };
    if !ok {
        return fail("the row could not be selected");
    }
    status_reply()
}

fn peek_reply(value: &Value) -> String {
    let close = value.get("close").and_then(|item| item.as_bool()).unwrap_or(false);
    unsafe {
        if close {
            let hwnd = crate::app(|app| app.peek);
            if !hwnd.0.is_null() {
                crate::close_peek(hwnd);
            }
        } else {
            crate::open_peek(crate::active_pane());
        }
    }
    status_reply()
}

fn group_reply(value: &Value) -> String {
    let Some(key) = value.get("key").and_then(|item| item.as_str()).filter(|key| !key.is_empty()) else {
        return fail("group needs a key");
    };
    let pane = crate::active_pane();
    if !showing(pane) {
        let ok = unsafe { crate::set_shown_group(pane, key) };
        return if ok { finish(json!({"kind": "explorer", "group": key})) } else { fail("group needs none, name, date, type, or size") };
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    match channel_group(hwnd, key) {
        Ok(view) => finish(visible_body(&view)),
        Err(message) => fail(&message),
    }
}

fn toggle_group_reply(value: &Value) -> String {
    let Some(id) = value.get("id").and_then(|item| item.as_str()).filter(|id| !id.is_empty()) else {
        return fail("toggle-group needs an id");
    };
    if !showing(crate::active_pane()) {
        return match unsafe { crate::harness_shell::shell_toggle_group(crate::active_pane(), id) } {
            Ok(point) => {
                let hwnd = unsafe { crate::harness_shell::shown_hwnd(crate::active_pane()) };
                if !hwnd_owned(hwnd) {
                    return fail("the folder list is not showing");
                }
                let x = point.get("x").and_then(|item| item.as_i64()).unwrap_or(0) as i32;
                let y = point.get("y").and_then(|item| item.as_i64()).unwrap_or(0) as i32;
                if !post_click(hwnd, x, y, false, false) {
                    return fail("the group header click could not be posted");
                }
                state_reply()
            }
            Err(message) => fail(&message),
        };
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    match channel_toggle_group(hwnd, id) {
        Ok(view) => finish(visible_body(&view)),
        Err(message) => fail(&message),
    }
}

fn scroll_reply(value: &Value) -> String {
    if !showing(crate::active_pane()) {
        let delta = value.get("delta").and_then(|item| item.as_i64()).map(|item| item as i32);
        let index = value.get("index").and_then(|item| item.as_u64()).map(|item| item as usize);
        let name = value.get("name").and_then(|item| item.as_str());
        return match unsafe { crate::harness_shell::shell_scroll(crate::active_pane(), delta, index, name) } {
            Ok(body) => finish(body),
            Err(message) => fail(&message),
        };
    }
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let how = match scroll_of(value) {
        Ok(how) => how,
        Err(message) => return fail(&message),
    };
    match channel_scroll(hwnd, how) {
        Ok(view) => finish(json!({"top": view.top, "focus": view.focus, "total": view.total})),
        Err(message) => fail(&message),
    }
}

/// Cancelled OLE drag of the current selection. The source returns cancel
/// before a drop target is entered. `image` writes the drag bitmap, not a
/// capture of another window.
fn dragstart_reply(value: &Value) -> String {
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let report = match channel_drag(hwnd) {
        Ok(report) => report,
        Err(message) => return fail(&message),
    };
    let mut written = String::new();
    if let Some(path) = value.get("image").and_then(|item| item.as_str()).filter(|path| !path.is_empty()) {
        if report.pixels.is_empty() || report.width == 0 || report.height == 0 {
            return fail("the drag image was not built");
        }
        let path = PathBuf::from(path);
        if path_blocked(&path) {
            return fail("that path is not a place the channel may write");
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = std::fs::create_dir_all(parent) {
                    return fail(&err.to_string());
                }
            }
        }
        let png = match unsafe { png_bytes(report.width, report.height, &report.pixels) } {
            Ok(png) => png,
            Err(err) => return fail(&err.message().to_string()),
        };
        if let Err(err) = std::fs::write(&path, png) {
            return fail(&err.to_string());
        }
        written = path.display().to_string();
    }
    let native = showing(crate::active_pane());
    finish(json!({"native": native, "image": report.image, "count": report.count, "cancelled": true, "path": written}))
}

fn drop_aim(value: &Value) -> std::result::Result<DropAim, String> {
    let index = value.get("index").and_then(|item| item.as_u64());
    let name = value.get("name").and_then(|item| item.as_str()).filter(|name| !name.is_empty());
    match (index, name) {
        (Some(index), None) => Ok(DropAim::Index(index as usize)),
        (None, Some(name)) => Ok(DropAim::Name(name.to_string())),
        _ => Err("dropon needs a row index or a folder name".to_string()),
    }
}

fn drop_paths(value: &Value) -> std::result::Result<Vec<String>, String> {
    let Some(paths) = value.get("paths").and_then(|item| item.as_array()) else {
        return Err("dropon needs paths".to_string());
    };
    let paths: Vec<String> = paths.iter().filter_map(|item| item.as_str().map(|path| path.to_string())).filter(|path| !path.is_empty()).collect();
    if paths.is_empty() {
        return Err("dropon needs paths".to_string());
    }
    Ok(paths)
}

fn drop_body(report: &DropReport) -> Value {
    json!({
        "native": report.native,
        "effect": report.effect,
        "dest": report.dest,
        "hot": report.hot,
        "kind": report.kind,
        "selected": report.selected,
        "dropped": report.dropped,
    })
}

/// DragEnter and DragOver on the native list. A shot is taken while the row
/// highlight is up, then DragLeave, unless `hold` keeps the drag for autoscroll.
/// Nothing is copied.
fn drophover_reply(value: &Value) -> String {
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let paths = match drop_paths(value) {
        Ok(paths) => paths,
        Err(message) => return fail(&message),
    };
    let copy = value.get("copy").and_then(|item| item.as_bool()).unwrap_or(true);
    let hold = value.get("hold").and_then(|item| item.as_bool()).unwrap_or(false);
    let shot = value.get("shot").and_then(|item| item.as_str()).filter(|path| !path.is_empty()).map(PathBuf::from);
    if let Some(path) = &shot {
        if path_blocked(path) {
            return fail("that path is not a place the channel may write");
        }
    }
    let aim = if let Some(edge) = value.get("edge").and_then(|item| item.as_str()).filter(|edge| !edge.is_empty()) {
        let Some((x, y)) = zone_client(hwnd, edge) else { return fail("edge must be top, bottom, top-inner, bottom-inner, middle, left, or right") };
        DropAim::At { x, y }
    } else {
        match drop_aim(value) {
            Ok(aim) => aim,
            Err(message) => return fail(&message),
        }
    };
    let report = match unsafe { channel_drop_begin(hwnd, aim, &paths, copy) } {
        Ok(report) => report,
        Err(message) => return fail(&message),
    };
    flush_list(hwnd);
    let snap = channel_state(hwnd);
    let shot_error = shot.as_ref().and_then(|path| capture_png(main_hwnd(), path, false).err());
    if !hold {
        unsafe { channel_drop_end(hwnd) };
    }
    if let Some(message) = shot_error {
        if hold {
            unsafe { channel_drop_end(hwnd) };
        }
        return fail(&message);
    }
    let mut body = drop_body(&report);
    merge_drag_snap(&mut body, snap.as_ref());
    if let Some(path) = shot {
        if let Some(map) = body.as_object_mut() {
            map.insert("shot".into(), json!(path.display().to_string()));
        }
    }
    finish(body)
}

fn dropat_reply(value: &Value) -> String {
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let Some(edge) = value.get("edge").and_then(|item| item.as_str()).filter(|edge| !edge.is_empty()) else {
        return fail("dropat needs an edge");
    };
    let Some((x, y)) = zone_client(hwnd, edge) else {
        return fail("edge must be top, bottom, top-inner, bottom-inner, middle, left, or right");
    };
    let report = match unsafe { channel_drop_at(hwnd, x, y) } {
        Ok(report) => report,
        Err(message) => return fail(&message),
    };
    flush_list(hwnd);
    let mut body = drop_body(&report);
    merge_drag_snap(&mut body, channel_state(hwnd).as_ref());
    finish(body)
}

fn dropend_reply() -> String {
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    unsafe { channel_drop_end(hwnd) };
    let mut body = json!({"ended": true});
    merge_drag_snap(&mut body, channel_state(hwnd).as_ref());
    finish(body)
}

fn merge_drag_snap(body: &mut Value, snap: Option<&Value>) {
    let Some(snap) = snap else { return };
    let Some(map) = body.as_object_mut() else { return };
    for key in ["top", "scroll_pos", "scroll_x", "scroll_y", "scroll_max", "client_w", "client_h", "drop_hot", "drop_under", "drop_under_folder", "drop_scroll", "drop_x", "drop_y"] {
        if let Some(value) = snap.get(key) {
            map.insert(key.into(), value.clone());
        }
    }
}

/// DragEnter, DragOver, and Drop into a row of the native list. The files must
/// already sit under the test trees. Copy is the default.
fn dropon_reply(value: &Value) -> String {
    let hwnd = match list_target() {
        Ok(hwnd) => hwnd,
        Err(message) => return fail(&message),
    };
    let aim = match drop_aim(value) {
        Ok(aim) => aim,
        Err(message) => return fail(&message),
    };
    let paths = match drop_paths(value) {
        Ok(paths) => paths,
        Err(message) => return fail(&message),
    };
    let copy = value.get("copy").and_then(|item| item.as_bool()).unwrap_or(true);
    match unsafe { channel_drop_commit(hwnd, aim, &paths, copy) } {
        Ok(report) => finish(drop_body(&report)),
        Err(message) => fail(&message),
    }
}

fn shot_reply(value: &Value) -> String {
    let Some(path) = value.get("path").and_then(|item| item.as_str()).filter(|path| !path.is_empty()) else {
        return fail("shot needs a path");
    };
    let target = value.get("target").and_then(|item| item.as_str()).unwrap_or("main");
    let screen = value.get("screen").and_then(|item| item.as_bool()).unwrap_or(false);
    let path = PathBuf::from(path);
    if path_blocked(&path) {
        return fail("that path is not a place the channel may write");
    }
    if target == "scene" {
        return match unsafe { capture_scene(&path) } {
            Ok((width, height, method)) => finish(json!({"path": path.display().to_string(), "width": width, "height": height, "method": method})),
            Err(message) => fail(&message),
        };
    }
    let hwnd = match target {
        "main" => main_hwnd(),
        "list" => {
            let hwnd = unsafe { crate::harness_shell::shown_hwnd(crate::active_pane()) };
            if !hwnd_owned(hwnd) {
                return fail("the folder list is not showing");
            }
            hwnd
        }
        "peek" => {
            let hwnd = crate::app(|app| app.peek);
            if hwnd.0.is_null() {
                return fail("quick look is not open");
            }
            hwnd
        }
        "pattern" => {
            let hwnd = crate::app(|app| app.matcher.as_ref().map(|box_| box_.hwnd).unwrap_or_default());
            if !hwnd_owned(hwnd) {
                return fail("pattern box is not open");
            }
            hwnd
        }
        "basket" => {
            let hwnd = crate::basket::window();
            if !hwnd_owned(hwnd) {
                return fail("basket is not open");
            }
            hwnd
        }
        "rename" => {
            let hwnd = crate::rename::window();
            if !hwnd_owned(hwnd) {
                return fail("batch rename is not open");
            }
            hwnd
        }
        _ => return fail("target must be main, list, peek, pattern, basket, rename, or scene"),
    };
    if !hwnd_owned(hwnd) {
        return fail("the target window is not part of this process");
    }
    match capture_png(hwnd, &path, screen) {
        Ok((width, height, method)) => finish(json!({"path": path.display().to_string(), "width": width, "height": height, "method": method})),
        Err(message) => fail(&message),
    }
}

/// Pattern select, basket add, and batch rename. These call the same functions
/// the shortcut table calls. Keys are still posted with `key`.
fn selop_reply(value: &Value) -> String {
    let op = value.get("op").and_then(|item| item.as_str()).unwrap_or("query");
    let pane = crate::active_pane();
    let failed = unsafe {
        match op {
            "query" => None,
            "pattern" => {
                crate::open_match(pane, value.get("desel").and_then(|item| item.as_bool()).unwrap_or(false));
                None
            }
            "text" => set_pattern_text(value.get("text").and_then(|item| item.as_str()).unwrap_or("")),
            "commit" => {
                if let Some(message) = set_pattern_text(value.get("text").and_then(|item| item.as_str()).unwrap_or("")) {
                    Some(message)
                } else {
                    crate::run_match(value.get("shift").and_then(|item| item.as_bool()).unwrap_or(false));
                    None
                }
            }
            "close-pattern" => {
                crate::close_match(true);
                None
            }
            "invert" => {
                crate::invert_selection(pane);
                None
            }
            "basket-add" => {
                crate::basket::add_active_selection();
                None
            }
            "basket-close" => {
                crate::basket::close();
                None
            }
            "rename-open" => {
                crate::rename::open_pane(pane);
                None
            }
            "rename-close" => {
                crate::rename::close();
                None
            }
            "rename-replace" => {
                let find = value.get("find").and_then(|item| item.as_str()).unwrap_or("");
                let replace = value.get("replace").and_then(|item| item.as_str()).unwrap_or("");
                if crate::rename::harness_replace(find, replace) { None } else { Some("rename did not apply") }
            }
            _ => Some("unknown selop"),
        }
    };
    if let Some(message) = failed {
        return fail(message);
    }
    unsafe { crate::update_status() };
    finish(selop_body())
}

unsafe fn set_pattern_text(text: &str) -> Option<&'static str> {
    let edit = crate::app(|app| app.matcher.as_ref().map(|box_| box_.edit).unwrap_or_default());
    if !hwnd_owned(edit) {
        return Some("pattern box is not open");
    }
    if SetWindowTextW(edit, &HSTRING::from(text)).is_err() {
        return Some("the pattern text could not be set");
    }
    None
}

fn selop_body() -> Value {
    let pane = crate::active_pane();
    let native = showing(pane);
    let list = if native { list_hwnd(pane) } else { HWND::default() };
    if native {
        flush_list(list);
    }
    let view = native.then(|| channel_view(list)).flatten();
    let (note, status, pattern, basket_paths) = crate::app(|app| {
        let note = app.note.as_ref().map(|(text, _)| text.clone()).unwrap_or_default();
        let pattern = app.matcher.as_ref().map(|box_| (box_.hwnd, box_.edit, box_.desel, text_of_edit(box_.edit))).unwrap_or_default();
        (note, app.status.clone(), pattern, app.s.file_basket.clone())
    });
    let names = if native {
        selected_paths(pane, 80)
            .unwrap_or_default()
            .into_iter()
            .map(|(path, _)| path.rsplit(['\\', '/']).next().unwrap_or("").to_string())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let list_rect = window_rect(list);
    let pattern_rect = window_rect(pattern.0);
    let rename_items: Vec<Value> = crate::rename::harness_items().into_iter().map(|(dir, name, folder)| json!({"dir": dir, "name": name, "folder": folder})).collect();
    json!({
        "kind": kind_name(native),
        "row_height": view.as_ref().map(|view| json!(view.row_h)).unwrap_or(Value::Null),
        "header_height": view.as_ref().map(|view| json!(view.header_h)).unwrap_or(Value::Null),
        "fallback": crate::pane::native::fallback_count(),
        "focus_name": view.as_ref().map(|view| json!(view.focus_name)).unwrap_or(Value::Null),
        "focus": view.as_ref().map(|view| json!(view.focus)).unwrap_or(Value::Null),
        "top": view.as_ref().map(|view| json!(view.top)).unwrap_or(Value::Null),
        "visible_start": view.as_ref().map(|view| json!(view.visible_start)).unwrap_or(Value::Null),
        "visible_end": view.as_ref().map(|view| json!(view.visible_end)).unwrap_or(Value::Null),
        "total": view.as_ref().map(|view| json!(view.total)).unwrap_or(Value::Null),
        "selected_names": names,
        "note": note,
        "status": status,
        "pattern": {
            "open": hwnd_owned(pattern.0),
            "desel": pattern.2,
            "text": pattern.3,
            "on_list": rects_overlap(list_rect, pattern_rect),
            "list": rect_json(list_rect),
            "box": rect_json(pattern_rect),
        },
        "basket": {
            "open": hwnd_owned(crate::basket::window()),
            "paths": basket_paths,
        },
        "rename": {
            "open": hwnd_owned(crate::rename::window()),
            "items": rename_items,
        },
    })
}

fn text_of_edit(edit: HWND) -> String {
    if edit.0.is_null() {
        return String::new();
    }
    unsafe { crate::text_of(edit) }
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    if !hwnd_owned(hwnd) {
        return None;
    }
    let mut rc = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rc).ok()? };
    Some(rc)
}

fn rects_overlap(a: Option<RECT>, b: Option<RECT>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn rect_json(rc: Option<RECT>) -> Value {
    let Some(rc) = rc else { return Value::Null };
    json!({"x": rc.left, "y": rc.top, "w": rc.right - rc.left, "h": rc.bottom - rc.top})
}

/// PrintWindow of the main window, with the pattern box stamped on if it is open.
/// Owned popups are not part of the owner's PrintWindow.
unsafe fn capture_scene(path: &Path) -> std::result::Result<(i32, i32, &'static str), String> {
    let main = main_hwnd();
    if !hwnd_owned(main) {
        return Err("main window is not open".to_string());
    }
    let mut base = print_only(main).map_err(|err| err.message().to_string())?;
    let mut method = "printwindow";
    let pattern = crate::app(|app| app.matcher.as_ref().map(|box_| box_.hwnd).unwrap_or_default());
    if hwnd_owned(pattern) {
        let pop = print_only(pattern).map_err(|err| err.message().to_string())?;
        let mut main_rc = RECT::default();
        let mut pop_rc = RECT::default();
        GetWindowRect(main, &mut main_rc).map_err(|err| err.message().to_string())?;
        GetWindowRect(pattern, &mut pop_rc).map_err(|err| err.message().to_string())?;
        stamp(&mut base, &pop, pop_rc.left - main_rc.left, pop_rc.top - main_rc.top);
        method = "printwindow+pattern";
    }
    write_png(path, &base)?;
    Ok((base.width, base.height, method))
}

unsafe fn print_only(hwnd: HWND) -> Result<Shot> {
    let _ = UpdateWindow(hwnd);
    let mut rc = RECT::default();
    GetWindowRect(hwnd, &mut rc)?;
    let width = rc.right - rc.left;
    let height = rc.bottom - rc.top;
    if width <= 0 || height <= 0 || width > 8192 || height > 8192 {
        return Err(Error::from(E_INVALIDARG));
    }
    let screen = GetDC(None);
    let mem = CreateCompatibleDC(Some(screen));
    let Some((bitmap, bits)) = dib(screen, width, height) else {
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        return Err(Error::from(E_OUTOFMEMORY));
    };
    let old = SelectObject(mem, bitmap.into());
    let printed = PrintWindow(hwnd.0, mem.0, PW_RENDERFULLCONTENT) != 0;
    if !printed {
        let _ = SelectObject(mem, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        return Err(Error::from(E_FAIL));
    }
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    std::ptr::copy_nonoverlapping(bits, pixels.as_mut_ptr(), pixels.len());
    let _ = SelectObject(mem, old);
    let _ = DeleteObject(bitmap.into());
    let _ = DeleteDC(mem);
    ReleaseDC(None, screen);
    Ok(Shot { width, height, pixels, method: "printwindow" })
}

fn stamp(base: &mut Shot, over: &Shot, dx: i32, dy: i32) {
    for y in 0..over.height {
        let by = y + dy;
        if by < 0 || by >= base.height {
            continue;
        }
        for x in 0..over.width {
            let bx = x + dx;
            if bx < 0 || bx >= base.width {
                continue;
            }
            let si = ((y as usize * over.width as usize) + x as usize) * 4;
            let di = ((by as usize * base.width as usize) + bx as usize) * 4;
            base.pixels[di..di + 3].copy_from_slice(&over.pixels[si..si + 3]);
            base.pixels[di + 3] = 255;
        }
    }
}

fn write_png(path: &Path, shot: &Shot) -> std::result::Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let png = unsafe { png_bytes(shot.width as u32, shot.height as u32, &shot.pixels) }.map_err(|err| err.message().to_string())?;
    let mut file = std::fs::File::create(path).map_err(|err| err.to_string())?;
    file.write_all(&png).map_err(|err| err.to_string())
}

fn native_view() -> Option<ChannelView> {
    let hwnd = list_target().ok()?;
    flush_list(hwnd);
    channel_view(hwnd)
}

fn list_target() -> std::result::Result<HWND, String> {
    let pane = crate::active_pane();
    if !showing(pane) {
        return Err("native list is not showing".to_string());
    }
    let hwnd = list_hwnd(pane);
    if !hwnd_owned(hwnd) {
        return Err("native list is not showing".to_string());
    }
    Ok(hwnd)
}

fn main_hwnd() -> HWND {
    let live = crate::app(|app| app.main);
    if hwnd_owned(live) {
        live
    } else {
        HWND(MAIN.load(Ordering::Acquire) as *mut c_void)
    }
}

fn pick_of(value: &Value) -> std::result::Result<ChannelPick, String> {
    let has_index = value.get("index").is_some();
    let has_name = value.get("name").and_then(|item| item.as_str()).is_some();
    if has_index == has_name {
        return Err("focus needs an index or a name".to_string());
    }
    if let Some(index) = value.get("index").and_then(|item| item.as_u64()) {
        return Ok(ChannelPick::Index(index as usize));
    }
    let name = value.get("name").and_then(|item| item.as_str()).unwrap_or("");
    if name.is_empty() {
        return Err("focus needs an index or a name".to_string());
    }
    Ok(ChannelPick::Name(name.to_string()))
}

fn scroll_of(value: &Value) -> std::result::Result<ChannelScroll, String> {
    let delta = value.get("delta").is_some();
    let index = value.get("index").is_some();
    let name = value.get("name").and_then(|item| item.as_str()).is_some();
    if usize::from(delta) + usize::from(index) + usize::from(name) != 1 {
        return Err("scroll takes one of delta, index, or name".to_string());
    }
    if let Some(delta) = value.get("delta").and_then(|item| item.as_i64()) {
        let delta = i32::try_from(delta).map_err(|_| "delta is out of range".to_string())?;
        return Ok(ChannelScroll::Delta(delta));
    }
    if let Some(index) = value.get("index").and_then(|item| item.as_u64()) {
        return Ok(ChannelScroll::Index(index as usize));
    }
    let name = value.get("name").and_then(|item| item.as_str()).unwrap_or("");
    Ok(ChannelScroll::Name(name.to_string()))
}

fn columns_of(view: &ChannelView) -> Vec<Value> {
    let dpi = view.dpi.max(1);
    let names = ["name", "date", "type", "size"];
    names
        .iter()
        .zip(view.widths)
        .map(|(id, width)| json!({"id": id, "width_px": width, "width_dip": width * 96 / dpi}))
        .collect()
}

fn visible_body(view: &ChannelView) -> Value {
    let rows: Vec<Value> = view
        .rows
        .iter()
        .map(|row| json!({"index": row.index, "name": row.name, "date": row.date, "type": row.kind, "size": row.size, "folder": row.folder, "row": row.row, "col": row.col, "show": row.show, "star": row.star}))
        .collect();
    json!({
        "kind": "native",
        "path": view.path,
        "view": view.mode,
        "cell_w": view.cell_w,
        "cell_h": view.cell_h,
        "icon_px": view.icon_px,
        "columns": view.grid_columns,
        "start": view.visible_start,
        "end": view.visible_end,
        "count": rows.len(),
        "total": view.total,
        "rows": rows,
    })
}

fn ready_body(view: &ChannelView) -> Value {
    json!({
        "kind": "native",
        "path": view.path,
        "ready": view.ready(),
        "painted": view.painted,
        "complete": view.listing_complete,
        "types": view.types_ready,
        "total": view.total,
    })
}

fn counters_reply() -> String {
    let snap = counter_snapshot();
    finish(json!({
        "paints": snap.paints,
        "rows_painted": snap.rows_painted,
        "text_layouts": snap.text_layouts,
        "invalidates": snap.invalidates,
        "idle_paints": snap.idle_paints,
    }))
}

fn thumbs_reply() -> String {
    let snap = crate::pane::native::thumbs::stats();
    finish(json!({
        "requests": snap.requests,
        "hits": snap.hits,
        "none": snap.none,
        "dropped": snap.dropped,
        "bytes": snap.bytes,
        "entries": snap.entries,
        "queue_len": snap.queue_len,
    }))
}

fn icons_reply() -> String {
    let snap = crate::pane::native::icons::stats();
    finish(json!({
        "queued": snap.queued,
        "resolved": snap.resolved,
        "dropped": snap.dropped,
        "hits": snap.hits,
        "pixel_bytes": snap.pixel_bytes,
        "entries": snap.entries,
        "hot": snap.hot,
        "cold": snap.cold,
        "index_entries": snap.index_entries,
        "queue_len": snap.queue_len,
    }))
}

pub(crate) fn kind_name(native: bool) -> &'static str {
    if native { "native" } else { "explorer" }
}

fn hwnd_bits(hwnd: HWND) -> i64 {
    if hwnd_owned(hwnd) { hwnd.0 as isize as i64 } else { 0 }
}

fn hwnd_owned(hwnd: HWND) -> bool {
    if hwnd.0.is_null() || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid != 0 && pid == unsafe { GetCurrentProcessId() }
}

fn flag(reply: &str, name: &str) -> bool {
    serde_json::from_str::<Value>(reply).ok().and_then(|body| body.get(name).and_then(|item| item.as_bool())).unwrap_or(false)
}

fn finish(mut body: Value) -> String {
    if let Some(map) = body.as_object_mut() {
        map.entry("v").or_insert_with(|| json!(1));
        map.entry("ok").or_insert_with(|| json!(true));
    }
    serde_json::to_string(&body).unwrap_or_else(|_| fail("reply was not json"))
}

fn fail(message: &str) -> String {
    serde_json::to_string(&json!({"v": 1, "ok": false, "error": message})).unwrap_or_else(|_| r#"{"v":1,"ok":false,"error":"command failed"}"#.to_string())
}

fn win32_code(err: &windows::core::Error) -> u32 {
    let hr = err.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 { hr & 0xFFFF } else { hr }
}

fn write_reply(pipe: HANDLE, reply: &str) -> Result<()> {
    let mut bytes = reply.as_bytes().to_vec();
    if !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    let mut wrote_all = 0usize;
    while wrote_all < bytes.len() {
        let mut wrote = 0u32;
        unsafe { WriteFile(pipe, Some(&bytes[wrote_all..]), Some(&mut wrote), None)? };
        if wrote == 0 {
            return Err(Error::from(E_FAIL));
        }
        wrote_all += wrote as usize;
    }
    Ok(())
}

fn path_blocked(path: &Path) -> bool {
    if path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.eq_ignore_ascii_case("grids.ini")) {
        return true;
    }
    let Ok(appdata) = std::env::var("APPDATA") else { return false };
    let banned = PathBuf::from(appdata).join("Maguro");
    path.starts_with(&banned)
}

struct Shot {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
    method: &'static str,
}

fn capture_png(hwnd: HWND, path: &Path, screen: bool) -> std::result::Result<(i32, i32, &'static str), String> {
    let shot = unsafe { capture_window(hwnd, screen) }.map_err(|err| err.message().to_string())?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let png = unsafe { png_bytes(shot.width as u32, shot.height as u32, &shot.pixels) }.map_err(|err| err.message().to_string())?;
    let mut file = std::fs::File::create(path).map_err(|err| err.to_string())?;
    file.write_all(&png).map_err(|err| err.to_string())?;
    Ok((shot.width, shot.height, shot.method))
}

unsafe fn capture_window(hwnd: HWND, from_screen: bool) -> Result<Shot> {
    let _ = UpdateWindow(hwnd);
    if from_screen {
        // Raise our window so the layered star overlay, which PrintWindow skips, is in the rect.
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    let mut rc = RECT::default();
    GetWindowRect(hwnd, &mut rc)?;
    let width = rc.right - rc.left;
    let height = rc.bottom - rc.top;
    if width <= 0 || height <= 0 || width > 8192 || height > 8192 {
        return Err(Error::from(E_INVALIDARG));
    }
    let screen = GetDC(None);
    let mem = CreateCompatibleDC(Some(screen));
    let (bitmap, bits) = dib(screen, width, height).ok_or_else(|| Error::from(E_OUTOFMEMORY))?;
    let old = SelectObject(mem, bitmap.into());
    let printed = !from_screen && PrintWindow(hwnd.0, mem.0, PW_RENDERFULLCONTENT) != 0;
    let method = if printed {
        "printwindow"
    } else {
        // Screen pixels include a layered star window. PrintWindow does not.
        if BitBlt(mem, 0, 0, width, height, Some(screen), rc.left, rc.top, SRCCOPY).is_err() {
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return Err(Error::from(E_FAIL));
        }
        if from_screen { "screen" } else { "window-rect" }
    };
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    std::ptr::copy_nonoverlapping(bits, pixels.as_mut_ptr(), pixels.len());
    let _ = SelectObject(mem, old);
    let _ = DeleteObject(bitmap.into());
    let _ = DeleteDC(mem);
    ReleaseDC(None, screen);
    Ok(Shot { width, height, pixels, method })
}

unsafe fn dib(dc: HDC, width: i32, height: i32) -> Option<(HBITMAP, *mut u8)> {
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
    let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        let _ = DeleteObject(bitmap.into());
        return None;
    }
    Some((bitmap, bits.cast()))
}

/// `CreateNewFrame`'s options bag is `IPropertyBag2`. Passing null here avoids
/// pulling StructuredStorage into the crate. The frame is then filled from the
/// captured pixels.
unsafe fn png_bytes(width: u32, height: u32, bgra: &[u8]) -> Result<Vec<u8>> {
    let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let out = SHCreateMemStream(None).ok_or_else(|| Error::from(E_OUTOFMEMORY))?;
    let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
    enc.Initialize(&out, WICBitmapEncoderNoCache)?;
    let frame = wic_frame(&enc)?;
    frame.SetSize(width, height)?;
    let mut format = GUID_WICPixelFormat32bppBGRA;
    frame.SetPixelFormat(&mut format)?;
    frame.WritePixels(height, width.saturating_mul(4), bgra)?;
    frame.Commit()?;
    enc.Commit()?;
    let mut len = 0u64;
    out.Seek(0, STREAM_SEEK_END, Some(&mut len))?;
    out.Seek(0, STREAM_SEEK_SET, None)?;
    let mut png = vec![0u8; len as usize];
    let mut read = 0u32;
    out.Read(png.as_mut_ptr().cast(), len as u32, Some(&mut read)).ok()?;
    png.truncate(read as usize);
    Ok(png)
}

#[repr(C)]
struct EncVtbl {
    unk: [usize; 3],
    initialize: usize,
    get_container: usize,
    get_info: usize,
    set_colors: usize,
    set_palette: usize,
    set_thumb: usize,
    set_preview: usize,
    create_frame: unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct FrameVtbl {
    unk: [usize; 3],
    initialize: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
}

unsafe fn wic_frame(enc: &IWICBitmapEncoder) -> Result<IWICBitmapFrameEncode> {
    let vt = &*(Interface::vtable(enc) as *const _ as *const EncVtbl);
    let mut raw = std::ptr::null_mut();
    let mut bag = std::ptr::null_mut();
    (vt.create_frame)(Interface::as_raw(enc), &mut raw, &mut bag).ok()?;
    if !bag.is_null() {
        let release = *(*(bag as *const *const usize)).add(2);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(release);
        release(bag);
    }
    let frame: IWICBitmapFrameEncode = Interface::from_raw(raw);
    let init = (*(Interface::vtable(&frame) as *const _ as *const FrameVtbl)).initialize;
    init(Interface::as_raw(&frame), std::ptr::null_mut()).ok()?;
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::{handle_line, kind_name, pipe_name};
    use serde_json::Value;

    #[test]
    fn the_pipe_name_stays_on_a_local_suffix() {
        assert_eq!(pipe_name("case-a"), Some(r"\\.\pipe\maguro-harness-case-a".to_string()));
        assert_eq!(pipe_name(r"\\.\pipe\custom_1"), Some(r"\\.\pipe\custom_1".to_string()));
        assert_eq!(pipe_name(""), None);
        assert_eq!(pipe_name("has space"), None);
        assert_eq!(pipe_name(r"..\x"), None);
        assert_eq!(pipe_name(r"\\.\pipe\a\b"), None);
    }

    #[test]
    fn an_unknown_command_is_an_error_object() {
        let reply = handle_line(r#"{"v":1,"cmd":"nope"}"#);
        let body: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(body["v"], 1);
        assert_eq!(body["ok"], false);
        assert!(body["error"].as_str().unwrap().contains("unknown command"), "{reply}");
    }

    #[test]
    fn a_missing_or_other_version_is_rejected() {
        assert_eq!(serde_json::from_str::<Value>(&handle_line(r#"{"cmd":"ready"}"#)).unwrap()["ok"], false);
        let body: Value = serde_json::from_str(&handle_line(r#"{"v":9,"cmd":"ready"}"#)).unwrap();
        assert_eq!(body["ok"], false);
        assert!(body["error"].as_str().unwrap().contains("version"), "{}", body);
    }

    #[test]
    fn bad_json_does_not_panic() {
        let body: Value = serde_json::from_str(&handle_line("not json")).unwrap();
        assert_eq!(body["ok"], false);
    }

    #[test]
    fn explorer_is_the_name_when_the_drawn_list_is_hidden() {
        assert_eq!(kind_name(false), "explorer");
        assert_eq!(kind_name(true), "native");
    }

    #[test]
    fn explorer_pane_commands_are_known() {
        for cmd in ["theme", "filter", "chrome", "refresh", "nav-back", "nav-forward", "dblclick", "wheel", "focus-list", "mods", "rename-hwnd", "dismiss-confirm", "rename-set", "rename-commit", "rename-cancel", "pane-focus"] {
            let line = format!(r#"{{"v":1,"cmd":"{cmd}"}}"#);
            let body: Value = serde_json::from_str(&handle_line(&line)).unwrap();
            let error = body["error"].as_str().unwrap_or("");
            assert!(!error.contains("unknown command"), "{cmd}: {body}");
        }
    }
}
