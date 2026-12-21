//! Two-seat input multiplexer core (platform-independent) + Windows backend.
//!
//! Seat 0 = host physical mouse/keyboard (owns the real system cursor).
//! Seat 1 = remote virtual seat fed by the RustDesk-core / web client channel:
//! its pointer is an overlay only; the system cursor is borrowed ("steered")
//! for the instant of a click / wheel / drag, then restored to the host.
//!
//! Honest limits (Windows has ONE foreground window, ONE system cursor,
//! ONE keyboard focus): two pointers can be *seen* and can click in
//! alternation on different windows; two keyboards cannot type truly
//! simultaneously into two windows. Keyboard/text is steered to the window
//! the remote seat last clicked, with leases so the seats do not interleave
//! inside one text field or break each other's IME composition.
//!
//! Logic reference: openMouse (github.com/alstonmendonca/openMouse,
//! Apache-2.0, C++/Win32) — Raw Input device distinction, WH_MOUSE_LL
//! intercept/re-inject per seat, overlay pointer, click-to-own, keyboard
//! steering. Reimplemented from scratch in Rust; no C++ code copied.
//! See NOTICE.md.

pub mod agent;
pub mod core;
pub mod gamepad;
pub mod integration;
#[cfg(windows)]
pub mod windows;

pub use core::{
    Button, Decision, ImeState, KeyEvent, Multiplexer, MultiplexerConfig, Point, RemoteEvent,
    SeatId, TextCommit, WindowId,
};
