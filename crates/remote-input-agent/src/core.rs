//! Platform-independent seat / ownership / IME / game-mode state machine.
//!
//! Everything security- or correctness-critical that can be decided without
//! Win32 lives here so it is unit-testable on any OS:
//! - remote events carry NO seat field: the core always attributes them to
//!   Seat 1, so a remote peer cannot forge "host" input through this API;
//! - session generation: events from a previous (disconnected / path-switched)
//!   session are rejected, so a stale relay queue cannot inject after switch;
//! - rate limiting (token bucket) + move coalescing budget;
//! - drag guard: while one seat drags, the other cannot click/steer;
//! - text-field lease: one seat at a time inside one window's text input;
//! - game mode: exactly one controlling seat, IME/text disabled, release-all
//!   on focus loss / disconnect / emergency stop;
//! - cleanup is idempotent and NEVER locks the screen or logs the user out.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeatId {
    /// Physical mouse/keyboard at the machine. Owns the system cursor.
    Host = 0,
    /// Remote virtual seat (web/RustDesk client). Overlay pointer only.
    Remote = 1,
}

impl SeatId {
    pub fn other(self) -> Self {
        match self {
            SeatId::Host => SeatId::Remote,
            SeatId::Remote => SeatId::Host,
        }
    }
}

/// Opaque window handle (HWND as usize on Windows; 0 = none/desktop).
pub type WindowId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

/// A raw key event (virtual-key code + scan code). Used for control keys and
/// game keys only — printable text from the remote seat arrives as
/// [`TextCommit`] (already composed by the client-side IME), never as a
/// sequence of layout-dependent keystrokes, and never changes host IME/layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub vk: u16,
    pub scan: u16,
    pub down: bool,
    pub extended: bool,
}

/// Unicode text already committed by the remote client's IME
/// (compositionstart/update happen in the browser; only compositionend /
/// final text crosses the wire). Host IME state is untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextCommit {
    pub text: String,
}

/// Events accepted from the remote channel. Deliberately has no seat field
/// and no "host" variant: attribution to Seat 1 is structural.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteEvent {
    /// Absolute move in host virtual-screen coordinates. Overlay only —
    /// must NOT move the system cursor.
    Move { pos: Point },
    /// Relative move (game/FPS). Only honoured in game mode for the
    /// controlling seat.
    MoveRelative { dx: i32, dy: i32 },
    Button { button: Button, down: bool, pos: Point },
    Wheel { delta_y: i32, delta_x: i32, pos: Point },
    Key(KeyEvent),
    Text(TextCommit),
    /// Client IME composition started/updated/ended (state only; the
    /// composing text itself is never injected into the host).
    Composition { active: bool },
}

/// What the Windows backend should do with an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Move overlay only; do not touch the system cursor.
    OverlayOnly,
    /// Borrow the system cursor: save host pos, move to `pos`, focus
    /// `window` if set, inject, restore host pos (unless `hold` for drag).
    SteerAndInject { pos: Point, window: Option<WindowId>, hold: bool },
    /// Inject key/text into the currently-steered foreground window.
    InjectKey,
    InjectText,
    /// Wheel at current cursor, no steering (game mode).
    InjectWheel,
    /// Relative mouse injection for game mode (no absolute positioning).
    InjectRelative { dx: i32, dy: i32 },
    /// Drop: `reason` is for local diagnostics only, never sent with key data.
    Reject(&'static str),
    /// Defer: host is mid-typing/composing; retry after it goes idle.
    Defer(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub struct MultiplexerConfig {
    /// Max remote events/sec sustained (token bucket). Moves are coalesced
    /// by the caller; this is the hard anti-flood ceiling.
    pub max_events_per_sec: u32,
    pub burst: u32,
    /// Max chars per text commit (IME commits are short; paste is separate).
    pub max_commit_chars: usize,
    /// How long a seat keeps a text-field lease after its last commit/key.
    pub text_lease_ms: u64,
    /// Remote text/key is deferred while host typed within this window,
    /// so a remote steer does not break a host IME composition in progress.
    pub host_typing_guard_ms: u64,
    /// Drag auto-release if the button-up never arrives (lost packet).
    pub drag_timeout_ms: u64,
}

impl Default for MultiplexerConfig {
    fn default() -> Self {
        Self {
            max_events_per_sec: 2000,
            burst: 4000,
            max_commit_chars: 512,
            text_lease_ms: 1500,
            host_typing_guard_ms: 800,
            drag_timeout_ms: 30_000,
        }
    }
}

/// Per-seat IME/composition state. Host state is observed only as
/// "recently typed" timestamps — composition content is never read/stored.
#[derive(Debug, Clone, Default)]
pub struct ImeState {
    pub composing: bool,
    pub target_window: Option<WindowId>,
    pub last_activity_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Desktop,
    /// One seat controls the game (single character / single aim).
    /// The other seat may move its overlay / watch, but cannot click into
    /// another window (that would steal focus from the game) until game
    /// mode ends or control is explicitly transferred.
    Game { controller: SeatId },
}

pub struct Multiplexer {
    cfg: MultiplexerConfig,
    enabled: bool,
    mode: Mode,
    /// Incremented on disconnect / path switch; stale events rejected.
    generation: u64,
    remote_pos: Point,
    host_pos: Point,
    /// Window each seat last clicked (its keyboard/text steering target).
    seat_window: [Option<WindowId>; 2],
    foreground: Option<WindowId>,
    /// Seat currently holding a mouse button down (drag guard).
    drag: Option<(SeatId, Button, u64)>,
    /// (window, seat, expiry_ms) text-field lease.
    /// Per-window text leases. A single-slot lease was reset whenever the
    /// other seat touched a different window, reopening interleave in the
    /// first field; leases now live per window until expiry (capped).
    text_leases: HashMap<WindowId, (SeatId, u64)>,
    ime: [ImeState; 2],
    /// Keys/buttons the remote seat currently holds down (for release-all).
    remote_keys_down: HashSet<u16>,
    remote_buttons_down: HashSet<Button>,
    // Token buckets, split move vs control (Claude cross-review): a move
    // flood must not starve key/button/text events.
    move_tokens: f64,
    control_tokens: f64,
    last_refill_ms: u64,
    /// Set by emergency hotkey / shutdown; backend must unhook + restore.
    stopped: bool,
}

impl Multiplexer {
    pub fn new(cfg: MultiplexerConfig) -> Self {
        Self {
            move_tokens: cfg.burst as f64,
            control_tokens: (cfg.burst / 4).max(64) as f64,
            cfg,
            enabled: true,
            mode: Mode::Desktop,
            generation: 1,
            remote_pos: Point::default(),
            host_pos: Point::default(),
            seat_window: [None, None],
            foreground: None,
            drag: None,
            text_leases: HashMap::new(),
            ime: [ImeState::default(), ImeState::default()],
            remote_keys_down: HashSet::new(),
            remote_buttons_down: HashSet::new(),
            last_refill_ms: 0,
            stopped: false,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn remote_pos(&self) -> Point {
        self.remote_pos
    }
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }
    pub fn in_game_mode(&self) -> bool {
        matches!(self.mode, Mode::Game { .. })
    }

    fn seat_idx(s: SeatId) -> usize {
        s as usize
    }

    fn take_token(&mut self, is_move: bool, now_ms: u64) -> bool {
        let elapsed = now_ms.saturating_sub(self.last_refill_ms) as f64 / 1000.0;
        self.last_refill_ms = now_ms;
        let rate = self.cfg.max_events_per_sec as f64;
        self.move_tokens = (self.move_tokens + elapsed * rate).min(self.cfg.burst as f64);
        self.control_tokens =
            (self.control_tokens + elapsed * rate / 4.0).min((self.cfg.burst / 4).max(64) as f64);
        let bucket = if is_move { &mut self.move_tokens } else { &mut self.control_tokens };
        if *bucket >= 1.0 {
            *bucket -= 1.0;
            true
        } else {
            false
        }
    }

    fn drag_expired(&mut self, now_ms: u64) {
        if let Some((_, _, since)) = self.drag {
            if now_ms.saturating_sub(since) > self.cfg.drag_timeout_ms {
                self.drag = None;
                self.remote_buttons_down.clear();
            }
        }
    }

    // ---- host observation (from Raw Input / LL hooks; no key content kept)

    /// Host physical mouse moved. System cursor already moved by Windows;
    /// we only remember the position so a remote steer can restore it.
    pub fn host_moved(&mut self, pos: Point) {
        self.host_pos = pos;
    }

    /// Host clicked `window`: host claims it as its steering target.
    /// Returns false if a remote drag is in progress (host click still goes
    /// through physically — Windows delivers it — but ownership of the
    /// *steering* model stays with the dragging seat until release).
    pub fn host_clicked(&mut self, window: WindowId, button: Button, down: bool, now_ms: u64) -> bool {
        self.drag_expired(now_ms);
        if down {
            // Drag guard (host side): while the remote seat drags, or while
            // it is the game controller, a host click must not steal the
            // steering model (seat window / foreground / IME target). The
            // physical click itself is never blocked by the hook (host can
            // always interrupt/emergency-stop), but ownership stays with
            // the dragging/controlling seat until release/exit.
            if matches!(self.drag, Some((SeatId::Remote, _, _)))
                || matches!(self.mode, Mode::Game { controller: SeatId::Remote })
            {
                return false;
            }
            if self.drag.is_none() {
                self.drag = Some((SeatId::Host, button, now_ms));
            }
            self.seat_window[0] = Some(window);
            self.foreground = Some(window);
            self.ime[0].target_window = Some(window);
        } else if matches!(self.drag, Some((SeatId::Host, b, _)) if b == button) {
            self.drag = None;
        }
        !matches!(self.drag, Some((SeatId::Remote, _, _)))
    }

    /// Host typed (any key). Only the timestamp is kept — never which key.
    /// This is the anti-keylogging invariant: there is no field in this
    /// struct that could hold a host keystroke history.
    pub fn host_typed(&mut self, now_ms: u64) {
        self.ime[0].last_activity_ms = now_ms;
        if let Some(w) = self.foreground {
            // Physical typing already happened: lease transfers to host
            // even if remote held it, else remote could commit right after
            // and interleave. Remote acquisition stays polite (Defer).
            self.force_text_lease(SeatId::Host, w, now_ms);
        }
    }

    pub fn set_foreground(&mut self, window: Option<WindowId>) {
        self.foreground = window;
    }

    fn prune_leases(&mut self, now_ms: u64) {
        self.text_leases.retain(|_, (_, expiry)| now_ms < *expiry);
        // Bound memory on a 4GB machine: at most 64 window leases.
        while self.text_leases.len() > 64 {
            if let Some(oldest) = self
                .text_leases
                .iter()
                .min_by_key(|(_, (_, expiry))| *expiry)
                .map(|(w, _)| *w)
            {
                self.text_leases.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn lease_holder(&mut self, window: WindowId, now_ms: u64) -> Option<SeatId> {
        self.prune_leases(now_ms);
        self.text_leases.get(&window).map(|(holder, _)| *holder)
    }

    fn force_text_lease(&mut self, seat: SeatId, window: WindowId, now_ms: u64) {
        self.prune_leases(now_ms);
        self.text_leases.insert(window, (seat, now_ms + self.cfg.text_lease_ms));
        self.prune_leases(now_ms);
    }

    fn acquire_text_lease(&mut self, seat: SeatId, window: WindowId, now_ms: u64) -> bool {
        match self.lease_holder(window, now_ms) {
            Some(holder) if holder != seat => false,
            _ => {
                self.force_text_lease(seat, window, now_ms);
                true
            }
        }
    }

    // ---- remote events -------------------------------------------------

    /// Entry point for the remote channel. `generation` must match the
    /// current session generation (bumped on disconnect / direct<->relay
    /// path switch) or the event is dropped as stale.
    /// `window_at_pos` is resolved by the backend (WindowFromPoint).
    pub fn remote_event(
        &mut self,
        generation: u64,
        ev: RemoteEvent,
        window_at_pos: Option<WindowId>,
        now_ms: u64,
    ) -> Decision {
        if self.stopped || !self.enabled {
            return Decision::Reject("stopped");
        }
        if generation != self.generation {
            return Decision::Reject("stale generation");
        }
        let is_move = matches!(ev, RemoteEvent::Move { .. } | RemoteEvent::MoveRelative { .. });
        if !self.take_token(is_move, now_ms) {
            return Decision::Reject("rate limited");
        }
        self.drag_expired(now_ms);

        match ev {
            RemoteEvent::Move { pos } => {
                self.remote_pos = pos;
                // During a remote drag the real cursor must follow (Windows
                // drag semantics); otherwise overlay only.
                if matches!(self.drag, Some((SeatId::Remote, _, _))) {
                    Decision::SteerAndInject { pos, window: None, hold: true }
                } else {
                    Decision::OverlayOnly
                }
            }
            RemoteEvent::MoveRelative { dx, dy } => match self.mode {
                Mode::Game { controller: SeatId::Remote } => {
                    // Clamp absurd deltas from a buggy/hostile client.
                    Decision::InjectRelative { dx: dx.clamp(-2000, 2000), dy: dy.clamp(-2000, 2000) }
                }
                _ => Decision::Reject("relative move only for game controller seat"),
            },
            RemoteEvent::Button { button, down, pos } => {
                self.remote_pos = pos;
                if let Mode::Game { controller } = self.mode {
                    if controller != SeatId::Remote {
                        return Decision::Reject("game controlled by host seat");
                    }
                    // Game controller clicks go to the game (foreground),
                    // no absolute steering.
                    if down {
                        self.remote_buttons_down.insert(button);
                    } else {
                        self.remote_buttons_down.remove(&button);
                    }
                    return Decision::InjectKey; // backend: button at current cursor
                }
                if down {
                    if let Some((SeatId::Host, _, _)) = self.drag {
                        return Decision::Reject("host is dragging");
                    }
                    // Clicking into a field the host is actively typing in
                    // moves the caret / breaks composition: lease applies
                    // to clicks too, not only text commits.
                    if let Some(w) = window_at_pos {
                        if self.lease_holder(w, now_ms) == Some(SeatId::Host) {
                            return Decision::Defer("host holds text lease on this window");
                        }
                    }
                    self.drag = Some((SeatId::Remote, button, now_ms));
                    self.remote_buttons_down.insert(button);
                    if let Some(w) = window_at_pos {
                        self.seat_window[1] = Some(w);
                        self.foreground = Some(w);
                        self.ime[1].target_window = Some(w);
                    }
                    Decision::SteerAndInject { pos, window: window_at_pos, hold: true }
                } else {
                    self.remote_buttons_down.remove(&button);
                    if matches!(self.drag, Some((SeatId::Remote, b, _)) if b == button) {
                        self.drag = None;
                    }
                    // Button-up must always be delivered (never stuck button),
                    // even if ownership changed meanwhile.
                    Decision::SteerAndInject { pos, window: None, hold: false }
                }
            }
            RemoteEvent::Wheel { pos, .. } => {
                self.remote_pos = pos;
                if let Mode::Game { controller } = self.mode {
                    // No absolute steering in game (would yank aim); wheel
                    // at current cursor for the controlling seat only.
                    return if controller == SeatId::Remote {
                        Decision::InjectWheel
                    } else {
                        Decision::Reject("game controlled by host seat")
                    };
                }
                if self.drag.is_some() {
                    return Decision::Reject("a seat is dragging");
                }
                if self.ime[1].composing {
                    return Decision::Defer("remote IME composing");
                }
                // Wheel must respect the text lease: scrolling a field the
                // host is composing in can break the composition/caret.
                let target = window_at_pos.or(self.foreground);
                if let Some(w) = target {
                    if self.lease_holder(w, now_ms) == Some(SeatId::Host) {
                        return Decision::Defer("host holds text lease on this window");
                    }
                }
                // Wheel follows the seat's pointer position, not focus:
                // steer cursor there, inject, restore.
                Decision::SteerAndInject { pos, window: None, hold: false }
            }
            RemoteEvent::Key(key) => {
                if let Mode::Game { controller } = self.mode {
                    if controller != SeatId::Remote {
                        return Decision::Reject("game controlled by host seat");
                    }
                    if key.down {
                        self.remote_keys_down.insert(key.vk);
                    } else {
                        self.remote_keys_down.remove(&key.vk);
                    }
                    return Decision::InjectKey;
                }
                // Desktop: keyboard steering — remote keys only go to the
                // window the remote seat owns, and only once it is foreground.
                // We do not yank focus away from a host who is typing.
                if !key.down {
                    // Key-up always delivered: never leave a stuck modifier.
                    self.remote_keys_down.remove(&key.vk);
                    return Decision::InjectKey;
                }
                if matches!(self.drag, Some((SeatId::Host, _, _))) {
                    return Decision::Defer("host is dragging");
                }
                match (self.seat_window[1], self.foreground) {
                    (Some(w), Some(fg)) if w == fg => {
                        if !self.acquire_text_lease(SeatId::Remote, w, now_ms) {
                            return Decision::Defer("host holds text lease");
                        }
                        self.remote_keys_down.insert(key.vk);
                        self.ime[1].last_activity_ms = now_ms;
                        Decision::InjectKey
                    }
                    (Some(_), _) => Decision::Defer("remote window not foreground; click to steer"),
                    (None, _) => Decision::Reject("remote seat owns no window yet"),
                }
            }
            RemoteEvent::Text(commit) => {
                if self.in_game_mode() {
                    return Decision::Reject("text/IME disabled in game mode");
                }
                if commit.text.chars().count() > self.cfg.max_commit_chars {
                    return Decision::Reject("commit too long");
                }
                // Reject control characters except tab/newline: a commit is
                // composed text, not a control channel.
                if commit.text.chars().any(|c| c.is_control() && c != '\t' && c != '\n') {
                    return Decision::Reject("control character in commit");
                }
                let Some(w) = self.seat_window[1] else {
                    return Decision::Reject("remote seat owns no window yet");
                };
                if self.foreground != Some(w) {
                    return Decision::Defer("remote window not foreground; click to steer");
                }
                // Do not break a host IME composition in another window by
                // stealing the foreground/steering right after host typing.
                // (Same-window case is covered by the lease below.)
                if self.seat_window[0] != Some(w)
                    && now_ms.saturating_sub(self.ime[0].last_activity_ms)
                        < self.cfg.host_typing_guard_ms
                    && self.ime[0].last_activity_ms != 0
                {
                    return Decision::Defer("host recently typed; protecting host IME");
                }
                if !self.acquire_text_lease(SeatId::Remote, w, now_ms) {
                    return Decision::Defer("host holds text lease on this field");
                }
                self.ime[1].last_activity_ms = now_ms;
                Decision::InjectText
            }
            RemoteEvent::Composition { active } => {
                self.ime[1].composing = active;
                Decision::OverlayOnly
            }
        }
    }

    // ---- game mode ------------------------------------------------------

    pub fn enter_game_mode(&mut self, controller: SeatId) {
        self.mode = Mode::Game { controller };
        self.ime[1].composing = false;
        self.text_leases.clear();
    }

    /// Leaving game mode (or focus loss) releases everything the remote
    /// seat holds. Returns (keys, buttons) the backend must release via
    /// SendInput key-up/button-up.
    pub fn exit_game_mode(&mut self) -> (Vec<u16>, Vec<Button>) {
        self.mode = Mode::Desktop;
        self.text_leases.clear();
        self.release_remote_held()
    }

    pub fn game_controller(&self) -> Option<SeatId> {
        match self.mode {
            Mode::Game { controller } => Some(controller),
            Mode::Desktop => None,
        }
    }

    // ---- lifecycle ------------------------------------------------------

    fn release_remote_held(&mut self) -> (Vec<u16>, Vec<Button>) {
        let keys: Vec<u16> = self.remote_keys_down.drain().collect();
        let buttons: Vec<Button> = self.remote_buttons_down.drain().collect();
        if matches!(self.drag, Some((SeatId::Remote, _, _))) {
            self.drag = None;
        }
        (keys, buttons)
    }

    /// Remote disconnected OR transport path switched (direct <-> relay /
    /// Cloudflare): release every held key/button, drop drag + leases,
    /// bump generation so queued events from the old path are stale.
    /// The host keeps full control; screen is NOT locked, no logout.
    pub fn on_disconnect_or_path_switch(&mut self) -> (Vec<u16>, Vec<Button>) {
        self.generation += 1;
        self.mode = Mode::Desktop;
        self.text_leases.clear();
        self.ime[1] = ImeState::default();
        self.release_remote_held()
    }

    /// Emergency stop (host hotkey) / shutdown: same release as disconnect,
    /// plus the backend must unhook, destroy overlay, restore cursor.
    /// Idempotent.
    pub fn emergency_stop(&mut self) -> (Vec<u16>, Vec<Button>) {
        if self.stopped {
            return (Vec::new(), Vec::new());
        }
        self.stopped = true;
        self.enabled = false;
        self.on_disconnect_or_path_switch()
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if on {
            self.stopped = false;
        }
    }

    pub fn host_pos(&self) -> Point {
        self.host_pos
    }

    pub fn seat_window(&self, seat: SeatId) -> Option<WindowId> {
        self.seat_window[Self::seat_idx(seat)]
    }

    pub fn ime_state(&self, seat: SeatId) -> &ImeState {
        &self.ime[Self::seat_idx(seat)]
    }
}

/// Emergency chord detection for the LL keyboard hook: Ctrl+Alt+Shift+F12.
/// Pure function of modifier state + vk; the hook keeps no key history.
pub fn is_emergency_chord(ctrl: bool, alt: bool, shift: bool, vk: u16) -> bool {
    ctrl && alt && shift && vk == 0x7B // VK_F12
}

/// Watchdog heartbeat logic: backend thread pings; if the message loop
/// stalls beyond `stall_ms`, the watchdog forces cleanup (unhook/restore)
/// from its own thread. (A hard process crash is handled by the external
/// supervisor in agent D restarting + running cursor/key restoration —
/// an in-process watchdog cannot run after its own process dies.)
#[derive(Debug)]
pub struct Watchdog {
    last_beat_ms: u64,
    stall_ms: u64,
    fired: bool,
}

impl Watchdog {
    pub fn new(stall_ms: u64) -> Self {
        Self { last_beat_ms: 0, stall_ms, fired: false }
    }
    pub fn beat(&mut self, now_ms: u64) {
        self.last_beat_ms = now_ms;
        self.fired = false;
    }
    /// True exactly once when a stall is first detected.
    pub fn check(&mut self, now_ms: u64) -> bool {
        if !self.fired
            && self.last_beat_ms != 0
            && now_ms.saturating_sub(self.last_beat_ms) > self.stall_ms
        {
            self.fired = true;
            true
        } else {
            false
        }
    }
}
