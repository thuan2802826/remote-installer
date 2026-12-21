//! Windows backend: LL hooks + Raw Input + overlay pointer + SendInput.
//!
//! Design invariants:
//! - Host input is NEVER blocked or altered by the hooks (always
//!   CallNextHookEx). The keyboard hook keeps no key history: it only
//!   checks the emergency chord and stamps "host typed at T" for IME
//!   protection. There is no log/buffer of host keystrokes anywhere.
//! - Every injected event carries `INJECT_MAGIC` in dwExtraInfo and the
//!   hooks ignore injected events (magic or LLMHF_INJECTED), so our own
//!   SendInput cannot loop back into the multiplexer — including a second
//!   instance, whose injections are also flagged injected by Windows.
//! - Remote move = overlay only. System cursor is borrowed only for
//!   click/wheel/drag and restored to the host position afterwards.
//! - Cleanup (disconnect / emergency / watchdog / Drop) releases held
//!   keys+buttons, unclips + re-shows cursor, restores host cursor,
//!   destroys overlay, unhooks. It never locks the screen or logs out.
//! - Runs in the interactive user session (per-session agent). A Session-0
//!   service cannot hook/inject into the user desktop; UIPI blocks
//!   injection into higher-integrity (elevated) windows — surfaced as
//!   "input not delivered", not bypassed.

use crate::core::{
    is_emergency_chord, Button, Decision, Multiplexer, MultiplexerConfig, Point, RemoteEvent,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RegisterRawInputDevices, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RID_INPUT,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallNextHookEx, ClipCursor, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, HHOOK, MSG, PeekMessageW,
    PM_NOREMOVE,
    PostQuitMessage, PostThreadMessageW, RegisterClassExW, SetForegroundWindow, SetCursorPos,
    SetLayeredWindowAttributes, SetTimer, SetWindowPos, SetWindowsHookExW, ShowCursor, ShowWindow,
    TranslateMessage, UnhookWindowsHookEx, WindowFromPoint, HWND_TOPMOST, LWA_ALPHA,
    SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOWNA,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_DESTROY, WM_INPUT, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

/// dwExtraInfo tag on every injected event (loop prevention).
pub const INJECT_MAGIC: usize = 0xE1A7_5EED_0001;
const LLMHF_INJECTED: u32 = 0x0000_0001;
const LLKHF_INJECTED: u32 = 0x0000_0010;
const WM_EMERGENCY: u32 = WM_APP + 1;
const WM_CLEANUP: u32 = WM_APP + 2;
const OVERLAY_SIZE: i32 = 26;
/// Remote pointer colour (orange) — visually distinct from host cursor.
const REMOTE_COLOR: COLORREF = COLORREF(0x0000_7AFF); // BGR: orange

/// Monotonic ms (DeepSeek review: SystemTime jumps with NTP and would
/// corrupt rate-limit/lease/watchdog math).
fn now_ms() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Watchdog wakeup without polling: condvar notified on cleanup/start
/// (Codex integration review), wait_timeout only as stall-check cadence.
fn watchdog_cv() -> &'static (Mutex<()>, std::sync::Condvar) {
    static CV: OnceLock<(Mutex<()>, std::sync::Condvar)> = OnceLock::new();
    CV.get_or_init(|| (Mutex::new(()), std::sync::Condvar::new()))
}
fn wake_watchdog() {
    watchdog_cv().1.notify_all();
}

struct Backend {
    mux: Multiplexer,
    overlay: usize, // HWND
    mouse_hook: usize,
    kbd_hook: usize,
    main_thread: u32,
    host_cursor: Point,
    cleaned: bool,
}

static STATE: OnceLock<Mutex<Backend>> = OnceLock::new();
static LAST_BEAT_MS: AtomicU64 = AtomicU64::new(0);
static WATCHDOG_ARMED: AtomicBool = AtomicBool::new(false);
/// Bumped per start(); a watchdog thread exits when its generation is stale
/// or disarmed, so NO thread/polling remains after disconnect (4GB budget:
/// dual-input runs only while a remote session is on).
static WATCHDOG_GEN: AtomicU64 = AtomicU64::new(0);
/// Main thread id mirrored lock-free so the emergency chord in the LL hook
/// never depends on acquiring the state mutex (try_lock could miss it).
static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);

fn state() -> &'static Mutex<Backend> {
    STATE.get_or_init(|| {
        Mutex::new(Backend {
            mux: Multiplexer::new(MultiplexerConfig::default()),
            overlay: 0,
            mouse_hook: 0,
            kbd_hook: 0,
            main_thread: 0,
            host_cursor: Point::default(),
            cleaned: true,
        })
    })
}

// ---------------------------------------------------------------- hooks

#[repr(C)]
struct MsLlHookStruct {
    pt: POINT,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra: usize,
}
#[repr(C)]
struct KbdLlHookStruct {
    vk: u32,
    scan: u32,
    flags: u32,
    time: u32,
    extra: usize,
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let s = &*(lparam.0 as *const MsLlHookStruct);
        let injected = s.extra == INJECT_MAGIC || (s.flags & LLMHF_INJECTED) != 0;
        if !injected {
            // Host physical mouse: observe only, never block.
            if let Ok(mut b) = state().try_lock() {
                let pos = Point { x: s.pt.x, y: s.pt.y };
                b.host_cursor = pos;
                b.mux.host_moved(pos);
                let (btn, down) = match wparam.0 as u32 {
                    WM_LBUTTONDOWN => (Some(Button::Left), true),
                    WM_LBUTTONUP => (Some(Button::Left), false),
                    WM_RBUTTONDOWN => (Some(Button::Right), true),
                    WM_RBUTTONUP => (Some(Button::Right), false),
                    WM_MBUTTONDOWN => (Some(Button::Middle), true),
                    WM_MBUTTONUP => (Some(Button::Middle), false),
                    WM_XBUTTONDOWN => (Some(Button::X1), true),
                    WM_XBUTTONUP => (Some(Button::X1), false),
                    _ => (None, false),
                };
                if let Some(btn) = btn {
                    let w = WindowFromPoint(s.pt).0 as usize;
                    b.mux.host_clicked(w, btn, down, now_ms());
                }
                if wparam.0 as u32 == WM_MOUSEMOVE {
                    // keep foreground model fresh
                    let fg = GetForegroundWindow().0 as usize;
                    b.mux.set_foreground(if fg == 0 { None } else { Some(fg) });
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn kbd_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && (wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN) {
        let s = &*(lparam.0 as *const KbdLlHookStruct);
        let injected = s.extra == INJECT_MAGIC || (s.flags & LLKHF_INJECTED) != 0;
        if !injected {
            // Emergency chord check + "host typed" timestamp ONLY.
            // The vk value is not stored, logged, or forwarded anywhere.
            let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
            let alt = GetAsyncKeyState(VK_MENU.0 as i32) < 0;
            let shift = GetAsyncKeyState(VK_SHIFT.0 as i32) < 0;
            if is_emergency_chord(ctrl, alt, shift, s.vk as u16) {
                let tid = MAIN_THREAD.load(Ordering::Relaxed);
                if tid != 0 {
                    let _ = PostThreadMessageW(tid, WM_EMERGENCY, WPARAM(0), LPARAM(0));
                }
            } else if let Ok(mut b) = state().try_lock() {
                b.mux.host_typed(now_ms());
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

// ---------------------------------------------------------------- overlay

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let brush = CreateSolidBrush(REMOTE_COLOR);
            let rect = RECT { left: 0, top: 0, right: OVERLAY_SIZE, bottom: OVERLAY_SIZE };
            let _ = FillRect(hdc, &rect, brush);
            let _ = DeleteObject(brush);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_INPUT => {
            // Raw Input: confirm host *physical* device activity. We read
            // only the header (device handle null = injected); key/mouse
            // payload is never read or stored.
            let mut size: u32 = 0;
            let hraw = HRAWINPUT(lparam.0 as *mut c_void);
            let _ = GetRawInputData(
                hraw,
                RID_INPUT,
                None,
                &mut size,
                std::mem::size_of::<RAWINPUTHEADER>() as u32,
            );
            if size > 0 && size < 4096 {
                let mut buf = vec![0u8; size as usize];
                let got = GetRawInputData(
                    hraw,
                    RID_INPUT,
                    Some(buf.as_mut_ptr() as *mut c_void),
                    &mut size,
                    std::mem::size_of::<RAWINPUTHEADER>() as u32,
                );
                if got != u32::MAX && buf.len() >= 16 {
                    // RAWINPUTHEADER.hDevice at offset 8 on x64.
                    let hdevice = usize::from_ne_bytes(buf[8..16].try_into().unwrap());
                    if hdevice != 0 {
                        if let Ok(mut b) = state().try_lock() {
                            let mut pt = POINT::default();
                            if GetCursorPos(&mut pt).is_ok() {
                                b.host_cursor = Point { x: pt.x, y: pt.y };
                            }
                        }
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            LAST_BEAT_MS.store(now_ms(), Ordering::Relaxed);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn create_overlay() -> Result<HWND, String> {
    unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
        let class_name: Vec<u16> = "RemoteInputMuxOverlay\0".encode_utf16().collect();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wndproc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc); // 0 if already registered (restart) — fine
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            OVERLAY_SIZE,
            OVERLAY_SIZE,
            None,
            None,
            hinstance,
            None,
        )
        .map_err(|e| e.to_string())?;
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 210, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        // Raw Input sink for host mouse+keyboard device distinction.
        let devices = [
            RAWINPUTDEVICE { usUsagePage: 0x01, usUsage: 0x02, dwFlags: RIDEV_INPUTSINK, hwndTarget: hwnd },
            RAWINPUTDEVICE { usUsagePage: 0x01, usUsage: 0x06, dwFlags: RIDEV_INPUTSINK, hwndTarget: hwnd },
        ];
        let _ = RegisterRawInputDevices(&devices, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
        let _ = SetTimer(hwnd, 1, 500, None);
        Ok(hwnd)
    }
}

fn move_overlay(pos: Point) {
    let overlay = state().lock().map(|b| b.overlay).unwrap_or(0);
    if overlay != 0 {
        unsafe {
            let _ = SetWindowPos(
                HWND(overlay as *mut c_void),
                HWND_TOPMOST,
                pos.x,
                pos.y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

// ---------------------------------------------------------------- injection

fn send_inputs(inputs: &[INPUT]) -> u32 {
    if inputs.is_empty() {
        return 0;
    }
    unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) }
}

fn mouse_input(flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS, data: u32, dx: i32, dy: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: INJECT_MAGIC },
        },
    }
}

fn key_input(vk: u16, scan: u16, up: bool, extended: bool) -> INPUT {
    let mut flags = windows::Win32::UI::Input::KeyboardAndMouse::KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INJECT_MAGIC },
        },
    }
}

fn inject_button(button: Button, down: bool) {
    let (flags, data) = match (button, down) {
        (Button::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (Button::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
        (Button::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (Button::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (Button::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (Button::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (Button::X1, true) => (MOUSEEVENTF_XDOWN, 0x0001),
        (Button::X1, false) => (MOUSEEVENTF_XUP, 0x0001),
        (Button::X2, true) => (MOUSEEVENTF_XDOWN, 0x0002),
        (Button::X2, false) => (MOUSEEVENTF_XUP, 0x0002),
    };
    send_inputs(&[mouse_input(flags, data, 0, 0)]);
}

/// Unicode text commit via KEYEVENTF_UNICODE (per UTF-16 code unit,
/// surrogate pairs preserved). Does not touch host IME/layout.
/// Alternatives and why not primary: PostMessage WM_CHAR (many apps,
/// Chromium/Electron included, ignore or mishandle it; no caret semantics),
/// UI Automation ValuePattern (only where the control exposes it; replaces
/// whole value, breaks incremental editing). SendInput+UNICODE is the
/// route that behaves like real typing in Win32/Chromium/Electron/UWP;
/// games using Raw Input/DirectInput ignore it — game mode uses raw keys.
fn inject_text(text: &str) {
    let mut inputs = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        for up in [false, true] {
            let mut flags = KEYEVENTF_UNICODE;
            if up {
                flags |= KEYEVENTF_KEYUP;
            }
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: INJECT_MAGIC,
                    },
                },
            });
        }
    }
    // Chunk to keep one SendInput call bounded.
    for chunk in inputs.chunks(256) {
        send_inputs(chunk);
    }
}

fn release_held(keys: &[u16], buttons: &[Button]) {
    for &vk in keys {
        send_inputs(&[key_input(vk, 0, true, false)]);
    }
    // Always release modifiers too: a stuck Shift/Ctrl/Alt/Win from a lost
    // key-up would poison the host seat (Caps/Shift/AltGr test cases).
    for vk in [0x10u16, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5] {
        send_inputs(&[key_input(vk, 0, true, false)]);
    }
    for &b in buttons {
        inject_button(b, false);
    }
}

/// Restore cursor clip/visibility/position for the host. Bounded ShowCursor
/// loop (counter semantics), ClipCursor(NULL) per watchdog review finding.
fn restore_host_cursor(saved: Point) {
    unsafe {
        let _ = ClipCursor(None);
        for _ in 0..10 {
            if ShowCursor(true) >= 0 {
                break;
            }
        }
        let _ = SetCursorPos(saved.x, saved.y);
    }
}

/// True only in an interactive user session. Session 0 (services) cannot
/// hook/inject the user desktop, so the host must not claim E-input
/// capability from there.
pub fn in_interactive_session() -> bool {
    unsafe {
        let mut session: u32 = 0;
        ProcessIdToSessionId(GetCurrentProcessId(), &mut session).is_ok() && session != 0
    }
}

// ---------------------------------------------------------------- public API

/// Start hooks + overlay. Call from the thread that will run [`run_loop`].
pub fn start() -> Result<(), String> {
    // Create this thread's message queue before publishing its id, else
    // PostThreadMessageW (emergency/cleanup) can fail/lose wakeup
    // (Codex + DeepSeek review).
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    let overlay = create_overlay()?;
    unsafe {
        let hinstance: HINSTANCE = match GetModuleHandleW(None) {
            Ok(h) => h.into(),
            Err(e) => {
                let _ = DestroyWindow(overlay);
                return Err(e.to_string());
            }
        };
        // Half-started start must leave nothing installed: a lone overlay
        // or a lone mouse hook with dual-input "off" would observe the
        // host seat for no session.
        let mh = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), hinstance, 0) {
            Ok(h) => h,
            Err(e) => {
                let _ = DestroyWindow(overlay);
                return Err(format!("WH_MOUSE_LL: {e}"));
            }
        };
        let kh = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(kbd_hook), hinstance, 0) {
            Ok(h) => h,
            Err(e) => {
                let _ = UnhookWindowsHookEx(mh);
                let _ = DestroyWindow(overlay);
                return Err(format!("WH_KEYBOARD_LL: {e}"));
            }
        };
        let mut b = state().lock().unwrap();
        b.overlay = overlay.0 as usize;
        b.mouse_hook = mh.0 as usize;
        b.kbd_hook = kh.0 as usize;
        b.main_thread = GetCurrentThreadId();
        MAIN_THREAD.store(b.main_thread, Ordering::Relaxed);
        b.cleaned = false;
        b.mux.set_enabled(true);
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            b.host_cursor = Point { x: pt.x, y: pt.y };
        }
    }
    LAST_BEAT_MS.store(now_ms(), Ordering::Relaxed);
    spawn_watchdog();
    Ok(())
}

fn spawn_watchdog() {
    let gen = WATCHDOG_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    WATCHDOG_ARMED.store(true, Ordering::SeqCst);
    std::thread::spawn(move || loop {
        let (lock, cv) = watchdog_cv();
        let guard = lock.lock().unwrap();
        let _ = cv.wait_timeout(guard, std::time::Duration::from_millis(1000)).unwrap();
        // Exit for good when the session ended or a newer session took
        // over: zero polling threads while dual-input is off.
        if !WATCHDOG_ARMED.load(Ordering::SeqCst)
            || WATCHDOG_GEN.load(Ordering::SeqCst) != gen
        {
            break;
        }
        let last = LAST_BEAT_MS.load(Ordering::Relaxed);
        if last != 0 && now_ms().saturating_sub(last) > 3000 {
            // Message loop stalled (or hung in a hook): force cleanup so
            // the host is never left with a borrowed/hidden cursor.
            cleanup();
            break;
        }
    });
}

/// Message loop; returns on WM_QUIT / emergency cleanup. Heartbeat via
/// overlay WM_TIMER (500 ms, only while overlay exists) feeds the watchdog.
pub fn run_loop() {
    unsafe {
        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                break;
            }
            if msg.message == WM_EMERGENCY {
                cleanup();
                break;
            }
            if msg.message == WM_CLEANUP {
                // Overlay must be destroyed on its owner thread.
                let overlay = state().lock().map(|mut b| {
                    let o = b.overlay;
                    b.overlay = 0;
                    o
                }).unwrap_or(0);
                if overlay != 0 {
                    let _ = DestroyWindow(HWND(overlay as *mut c_void));
                }
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Feed one remote event (from the authenticated RustDesk-core channel).
/// Returns the core decision for logging/metrics (never key content).
pub fn handle_remote(generation: u64, ev: RemoteEvent) -> Decision {
    let window_at_pos = match &ev {
        RemoteEvent::Button { pos, .. } | RemoteEvent::Wheel { pos, .. } => unsafe {
            let w = WindowFromPoint(POINT { x: pos.x, y: pos.y }).0 as usize;
            if w == 0 { None } else { Some(w) }
        },
        _ => None,
    };
    // Decide under lock; inject after releasing it (hook callbacks must
    // never wait on a SendInput in progress — LowLevelHooksTimeout).
    let (decision, host_cursor) = {
        let mut b = state().lock().unwrap();
        let fg = unsafe { GetForegroundWindow().0 as usize };
        b.mux.set_foreground(if fg == 0 { None } else { Some(fg) });
        let d = b.mux.remote_event(generation, ev.clone(), window_at_pos, now_ms());
        (d, b.host_cursor)
    };

    match (&decision, &ev) {
        (Decision::OverlayOnly, RemoteEvent::Move { pos }) => move_overlay(*pos),
        (Decision::SteerAndInject { pos, window, hold }, _) => {
            move_overlay(*pos);
            unsafe {
                let _ = SetCursorPos(pos.x, pos.y);
                if let Some(w) = window {
                    let hwnd = HWND(*w as *mut c_void);
                    let _ = BringWindowToTop(hwnd);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            match &ev {
                RemoteEvent::Button { button, down, .. } => inject_button(*button, *down),
                RemoteEvent::Wheel { delta_y, delta_x, .. } => {
                    if *delta_y != 0 {
                        send_inputs(&[mouse_input(MOUSEEVENTF_WHEEL, *delta_y as u32, 0, 0)]);
                    }
                    if *delta_x != 0 {
                        send_inputs(&[mouse_input(MOUSEEVENTF_HWHEEL, *delta_x as u32, 0, 0)]);
                    }
                }
                RemoteEvent::Move { .. } => {} // drag follow: cursor already moved
                _ => {}
            }
            if !hold {
                restore_host_cursor(host_cursor);
            }
        }
        (Decision::InjectKey, RemoteEvent::Key(k)) => {
            send_inputs(&[key_input(k.vk, k.scan, !k.down, k.extended)]);
        }
        (Decision::InjectKey, RemoteEvent::Button { button, down, .. }) => {
            inject_button(*button, *down); // game mode: at current cursor
        }
        (Decision::InjectText, RemoteEvent::Text(t)) => inject_text(&t.text),
        (Decision::InjectWheel, RemoteEvent::Wheel { delta_y, delta_x, .. }) => {
            if *delta_y != 0 {
                send_inputs(&[mouse_input(MOUSEEVENTF_WHEEL, *delta_y as u32, 0, 0)]);
            }
            if *delta_x != 0 {
                send_inputs(&[mouse_input(MOUSEEVENTF_HWHEEL, *delta_x as u32, 0, 0)]);
            }
        }
        (Decision::InjectRelative { dx, dy }, _) => {
            send_inputs(&[mouse_input(MOUSEEVENTF_MOVE, 0, *dx, *dy)]);
        }
        _ => {}
    }
    decision
}

pub fn current_generation() -> u64 {
    state().lock().map(|b| b.mux.generation()).unwrap_or(0)
}

pub fn enter_game_mode(controller: crate::core::SeatId) {
    if let Ok(mut b) = state().lock() {
        b.mux.enter_game_mode(controller);
    }
}

pub fn exit_game_mode() {
    let held = state().lock().map(|mut b| b.mux.exit_game_mode()).unwrap_or_default();
    release_held(&held.0, &held.1);
    let host = state().lock().map(|b| b.host_cursor).unwrap_or_default();
    restore_host_cursor(host);
}

/// Transport path switched (direct P2P <-> relay Singapore / Cloudflare):
/// release held keys/buttons so nothing sticks across the switch, bump
/// generation so in-flight events from the old path are dropped. Hooks and
/// overlay stay up; session continues on the new path.
pub fn on_path_switch() {
    let held = state()
        .lock()
        .map(|mut b| b.mux.on_disconnect_or_path_switch())
        .unwrap_or_default();
    release_held(&held.0, &held.1);
}

/// Remote disconnected: full cleanup — release held input, unhook, destroy
/// overlay, restore host cursor. Host keeps using the machine; the screen
/// is NOT locked and the user is NOT logged out.
pub fn on_disconnect() {
    cleanup();
}

/// Idempotent full cleanup (also emergency hotkey + watchdog path).
pub fn cleanup() {
    WATCHDOG_ARMED.store(false, Ordering::SeqCst);
    LAST_BEAT_MS.store(0, Ordering::Relaxed);
    wake_watchdog();
    let (keys, buttons, overlay, mh, kh, host_cursor) = {
        let mut b = match state().lock() {
            Ok(b) => b,
            Err(_) => return,
        };
        if b.cleaned {
            return;
        }
        b.cleaned = true;
        let (k, btn) = b.mux.emergency_stop();
        (k, btn, b.overlay, b.mouse_hook, b.kbd_hook, b.host_cursor)
    };
    release_held(&keys, &buttons);
    unsafe {
        if mh != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(mh as *mut c_void));
        }
        if kh != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(kh as *mut c_void));
        }
        if overlay != 0 {
            let owner = MAIN_THREAD.load(Ordering::Relaxed);
            if owner == 0 || owner == GetCurrentThreadId() {
                let _ = DestroyWindow(HWND(overlay as *mut c_void));
            } else {
                // DestroyWindow from a non-owner thread fails; ask the
                // loop thread to destroy + exit (Claude review).
                let _ = PostThreadMessageW(owner, WM_CLEANUP, WPARAM(0), LPARAM(0));
            }
        }
    }
    restore_host_cursor(host_cursor);
    if let Ok(mut b) = state().lock() {
        if MAIN_THREAD.load(Ordering::Relaxed) == unsafe { GetCurrentThreadId() } {
            b.overlay = 0;
        }
        b.mouse_hook = 0;
        b.kbd_hook = 0;
    }
}

/// Startup restoration after a previous crash (called by agent D's
/// supervisor before start): unclip, re-show cursor, release modifiers.
/// An in-process watchdog cannot run after its own process dies — this is
/// the external half of the watchdog story.
pub fn restore_after_crash() {
    release_held(&[], &[]);
    unsafe {
        let _ = ClipCursor(None);
        for _ in 0..10 {
            if ShowCursor(true) >= 0 {
                break;
            }
        }
    }
}

// ---------------------------------------------------------------- agent host

/// Per-monitor DPI awareness (V2) so overlay/click coordinates are physical
/// pixels matching the captured screen on scaled displays. Also embedded
/// as a manifest for msvc builds (build.rs); this runtime call covers gnu
/// builds and any manifest the loader ignored. Call once at startup,
/// before creating windows. Best-effort: failure only degrades scaling.
pub fn set_dpi_awareness() {
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Single-instance guard: named mutex in the user session. Returns false
/// when another agent instance already holds it (caller exits 0 silently).
/// The handle is intentionally leaked — it must live as long as the
/// process; Windows releases it on exit/crash.
pub fn acquire_single_instance(name: &str) -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let wide: Vec<u16> = format!("Local\\{name}\0").encode_utf16().collect();
    unsafe {
        match CreateMutexW(None, false, PCWSTR(wide.as_ptr())) {
            Ok(_handle) => GetLastError() != ERROR_ALREADY_EXISTS,
            Err(_) => true, // cannot create: do not block the only agent
        }
    }
}

/// True when the input desktop is not the user's "Default" desktop —
/// i.e. the session is locked (Winlogon desktop) or a UAC secure-desktop
/// prompt is up. The transport polls this while dual-input is on and
/// releases everything on lock, so no remote key/button stays held into
/// the lock screen and nothing injects at the credential prompt.
pub fn input_desktop_locked() -> bool {
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
    };
    unsafe {
        let Ok(desktop) = OpenInputDesktop(
            windows::Win32::System::StationsAndDesktops::DESKTOP_CONTROL_FLAGS(0),
            false,
            windows::Win32::System::StationsAndDesktops::DESKTOP_ACCESS_FLAGS(0x0001), // DESKTOP_READOBJECTS
        ) else {
            return true; // cannot open input desktop: treat as locked
        };
        let mut buf = [0u16; 64];
        let mut needed: u32 = 0;
        let ok = GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desktop.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut c_void),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        );
        let _ = CloseDesktop(desktop);
        if ok.is_err() {
            return true;
        }
        let name: String = buf.iter().take_while(|&&c| c != 0).map(|&c| c as u8 as char).collect();
        !name.eq_ignore_ascii_case("Default")
    }
}
