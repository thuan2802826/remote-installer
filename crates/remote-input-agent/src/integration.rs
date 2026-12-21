//! Host-agent / rclient integration layer.
//!
//! Truth rules (no fake toggles):
//! - Capabilities are derived only from runtime probes supplied by the host
//!   process (Windows interactive session, compiled ViGEm backend, recorded
//!   driver consent). A web/config flag can never turn a capability on.
//! - Dual-input hooks/overlay start only when the user enables dual-input;
//!   the virtual gamepad is created only when gamepad is enabled AND a real
//!   client pad sends its first state. Idle = no hooks, no overlay, no pad.
//! - Disconnect / disable / path-switch releases held keys, buttons and pads
//!   and bumps the wire generation. The screen is NEVER locked.

use crate::core::{Decision, RemoteEvent, SeatId};
use crate::gamepad::{PadManager, PadState, VirtualPad};
use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    pub supported: bool,
    pub reason: String,
}
impl Capability {
    pub fn yes() -> Self { Self { supported: true, reason: String::new() } }
    pub fn no(reason: &str) -> Self { Self { supported: false, reason: reason.into() } }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub dual_input: Capability,
    pub game_mode: Capability,
    pub ime: Capability,
    pub gamepad: Capability,
}

/// Runtime facts probed by the host process. Never populated from web input.
#[derive(Debug, Clone, Copy, Default)]
pub struct HostProbe {
    /// Running on Windows in the interactive user session (not Session 0).
    pub windows_interactive: bool,
    /// ViGEm backend compiled in (`vigem` feature).
    pub vigem_compiled: bool,
    /// User consented in the installer to the virtual-gamepad driver.
    pub gamepad_driver_consented: bool,
}

impl Capabilities {
    pub fn from_probe(p: HostProbe) -> Self {
        if !p.windows_interactive {
            let r = "Máy đích chưa chạy host agent E-input trong phiên Windows tương tác.";
            return Self {
                dual_input: Capability::no(r),
                game_mode: Capability::no(r),
                ime: Capability::no(r),
                gamepad: Capability::no(r),
            };
        }
        let gamepad = if !p.vigem_compiled {
            Capability::no("Host agent chưa build backend tay cầm ảo (ViGEm).")
        } else if !p.gamepad_driver_consented {
            Capability::no("Chưa đồng ý cài driver tay cầm ảo ViGEmBus trên máy đích.")
        } else {
            // Driver presence is verified for real on first enable; a failed
            // connect downgrades this capability (see SessionController).
            Capability::yes()
        };
        Self {
            dual_input: Capability::yes(),
            game_mode: Capability::yes(),
            ime: Capability::yes(),
            gamepad,
        }
    }

    /// JSON shape consumed by C-web `applyCapabilities` / rclient fork.
    pub fn to_json(&self) -> String {
        fn cap(c: &Capability) -> String {
            format!("{{\"supported\":{},\"reason\":{}}}", c.supported, json_str(&c.reason))
        }
        format!(
            "{{\"dualInput\":{},\"gameMode\":{},\"ime\":{},\"gamepad\":{}}}",
            cap(&self.dual_input), cap(&self.game_mode), cap(&self.ime), cap(&self.gamepad)
        )
    }
}

pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Platform backend the controller drives. Windows impl below; tests use a
/// recording fake to prove start/stop/release ordering.
pub trait InputBackend {
    fn start_dual(&mut self) -> Result<(), String>;
    /// Release held input, unhook, destroy overlay, restore host cursor.
    fn stop_dual(&mut self);
    fn handle(&mut self, ev: RemoteEvent) -> Decision;
    fn enter_game(&mut self, controller: SeatId);
    fn exit_game(&mut self);
    /// Path switch: release held input, keep hooks up.
    fn path_switch(&mut self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission { View, Control }

pub struct SessionController<B: InputBackend, P: VirtualPad> {
    backend: B,
    caps: Capabilities,
    permission: Permission,
    dual_on: bool,
    game_on: bool,
    gamepad_on: bool,
    generation: u64,
    queue: VecDeque<(u64, RemoteEvent)>,
    latest_move: Option<(u64, RemoteEvent)>,
    queue_cap: usize,
    pads: PadManager<P>,
    /// ViGEm connect already failed once: a later probe refresh must not
    /// resurrect the gamepad capability until the agent restarts.
    gamepad_failed: bool,
}

impl<B: InputBackend, P: VirtualPad> SessionController<B, P> {
    pub fn new(backend: B, probe: HostProbe, permission: Permission) -> Self {
        Self {
            backend,
            caps: Capabilities::from_probe(probe),
            permission,
            dual_on: false,
            game_on: false,
            gamepad_on: false,
            generation: 1,
            queue: VecDeque::new(),
            latest_move: None,
            queue_cap: 256,
            pads: PadManager::new(4),
            gamepad_failed: false,
        }
    }

    pub fn capabilities(&self) -> &Capabilities { &self.caps }
    pub fn permission(&self) -> Permission { self.permission }

    /// Permission change from the relay (host-ready / revoke). Downgrading
    /// to View while anything is on releases ALL held input immediately —
    /// a revoked controller must not leave a key/button/pad stuck.
    pub fn set_permission(&mut self, p: Permission) {
        if p == Permission::View && self.permission == Permission::Control
            && (self.dual_on || self.game_on || self.gamepad_on)
        {
            self.disconnect();
        }
        self.permission = p;
    }

    /// Re-probe host facts (interactive session can appear/disappear across
    /// reconnects: logon, RDP, lock). Only applied while dual is off so a
    /// live session is never silently re-capped; losing interactivity while
    /// dual is ON is handled by the transport calling disconnect().
    pub fn refresh_caps(&mut self, probe: HostProbe) {
        if self.dual_on { return; }
        let mut caps = Capabilities::from_probe(probe);
        if self.gamepad_failed && caps.gamepad.supported {
            caps.gamepad = self.caps.gamepad.clone();
        }
        self.caps = caps;
    }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn dual_on(&self) -> bool { self.dual_on }
    pub fn game_on(&self) -> bool { self.game_on }
    pub fn gamepad_on(&self) -> bool { self.gamepad_on }
    pub fn queued(&self) -> usize { self.queue.len() + self.latest_move.is_some() as usize }
    pub fn active_pads(&self) -> usize { self.pads.active_count() }
    /// Invariant reported to the client: disconnect never locks the screen.
    pub fn lock_on_disconnect(&self) -> bool { false }

    fn require_control(&self) -> Result<(), String> {
        if self.permission == Permission::View {
            return Err("guest_view_only".into());
        }
        Ok(())
    }

    pub fn set_dual(&mut self, on: bool) -> Result<(), String> {
        if on == self.dual_on { return Ok(()); }
        if on {
            self.require_control()?;
            if !self.caps.dual_input.supported {
                return Err(self.caps.dual_input.reason.clone());
            }
            // Hooks/overlay exist only from this moment (light on 4GB host).
            self.backend.start_dual()?;
            self.dual_on = true;
        } else {
            self.set_game(false)?;
            self.set_gamepad(false)?;
            self.queue.clear();
            self.latest_move = None;
            self.backend.stop_dual(); // releases keys/buttons, restores cursor
            self.dual_on = false;
            self.generation += 1; // queued wire events from before are stale
        }
        Ok(())
    }

    pub fn set_game(&mut self, on: bool) -> Result<(), String> {
        if on == self.game_on { return Ok(()); }
        if on {
            self.require_control()?;
            if !self.caps.game_mode.supported {
                return Err(self.caps.game_mode.reason.clone());
            }
            if !self.dual_on {
                return Err("Bật 2 chuột + 2 phím trước khi vào chế độ Game.".into());
            }
            self.backend.enter_game(SeatId::Remote);
            self.game_on = true;
        } else {
            self.backend.exit_game(); // releases held keys/buttons
            self.game_on = false;
        }
        Ok(())
    }

    pub fn set_gamepad(&mut self, on: bool) -> Result<(), String> {
        if on == self.gamepad_on { return Ok(()); }
        if on {
            self.require_control()?;
            if !self.caps.gamepad.supported {
                return Err(self.caps.gamepad.reason.clone());
            }
            // Flag only: virtual pad is created lazily on first real pad
            // state, so enabling with no controller costs nothing.
            self.gamepad_on = true;
        } else {
            self.pads.remove_all(); // neutral report + unplug
            self.gamepad_on = false;
        }
        Ok(())
    }

    /// Queue one wire event. Moves coalesce (newest wins); control events are
    /// never silently dropped — a full queue is backpressure to transport.
    pub fn submit(&mut self, generation: u64, ev: RemoteEvent) -> Result<(), String> {
        self.require_control()?;
        if generation != self.generation {
            return Err("stale_generation".into());
        }
        if !self.dual_on {
            return Err("dual_input_off".into());
        }
        if self.game_on && matches!(ev, RemoteEvent::Text(_) | RemoteEvent::Composition { .. }) {
            return Err("ime_disabled_in_game".into());
        }
        let is_move = matches!(ev, RemoteEvent::Move { .. } | RemoteEvent::MoveRelative { .. });
        if is_move {
            // Moves never enter the control FIFO: newest overwrites, so a
            // move flood cannot starve or evict key/button/text events.
            self.latest_move = Some((generation, ev));
            return Ok(());
        }
        if self.queue.len() >= self.queue_cap {
            // Explicit backpressure; never drop a control event (a lost
            // key-up would stick a key on the host).
            return Err("queue_full".into());
        }
        self.queue.push_back((generation, ev));
        Ok(())
    }

    /// Drain queued events into the backend. Deferred events (IME/text lease
    /// held by host seat) are returned for the transport to retry shortly —
    /// they are not injected out of order and not dropped silently.
    pub fn drain(&mut self) -> Vec<RemoteEvent> {
        let mut deferred = Vec::new();
        // Generation re-checked at dequeue, immediately before injection:
        // an event queued before disable/path-switch must not inject after.
        if let Some((gen, ev)) = self.latest_move.take() {
            if gen == self.generation && self.dual_on {
                self.backend.handle(ev);
            }
        }
        while let Some((gen, ev)) = self.queue.pop_front() {
            if gen != self.generation || !self.dual_on {
                continue; // stale: drop, never inject
            }
            match self.backend.handle(ev.clone()) {
                Decision::Defer(_) => deferred.push(ev),
                _ => {}
            }
        }
        deferred
    }

    /// First state from a real client pad lazily creates the virtual pad via
    /// `factory`. Connect failure downgrades the gamepad capability to the
    /// real reason instead of pretending the toggle worked.
    pub fn pad_update<F: FnMut() -> Result<P, String>>(
        &mut self, generation: u64, index: usize, state: PadState, mut factory: F,
    ) -> Result<(), String> {
        self.require_control()?;
        if generation != self.generation { return Err("stale_generation".into()); }
        if !self.gamepad_on { return Err("gamepad_off".into()); }
        if self.pads.update(index, state).is_err() {
            match factory() {
                Ok(pad) => {
                    self.pads.attach(index, pad)?;
                    self.pads.update(index, state)?;
                }
                Err(e) => {
                    self.gamepad_failed = true;
                    self.caps.gamepad = Capability::no(&e);
                    self.gamepad_on = false;
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn pad_disconnect(&mut self, index: usize) {
        // Neutral + unplug just this slot via remove_all semantics per slot:
        // PadManager has no per-slot remove, so update neutral; full removal
        // happens on gamepad-off/disconnect. Neutral guarantees no stuck btn.
        let _ = self.pads.update(index, PadState::neutral());
    }

    pub fn path_switch(&mut self) {
        self.queue.clear();
        self.latest_move = None;
        self.pads.remove_all();
        if self.dual_on {
            self.backend.path_switch(); // release held, hooks stay up
        }
        self.generation += 1;
    }

    /// Full session teardown. Idempotent. Never locks the screen.
    pub fn disconnect(&mut self) {
        self.queue.clear();
        self.latest_move = None;
        self.pads.remove_all();
        if self.game_on {
            self.backend.exit_game();
            self.game_on = false;
        }
        if self.dual_on {
            self.backend.stop_dual();
            self.dual_on = false;
        }
        self.gamepad_on = false;
        self.generation += 1;
    }

    pub fn state_json(&self) -> String {
        self.state_json_with_generation(self.generation)
    }

    /// Same state, but reporting the relay (wire) generation instead of the
    /// controller-internal one. The wire generation is the one the web
    /// client stamps on events; the internal one only guards the local
    /// queue across disable/path-switch inside one wire session.
    pub fn state_json_with_generation(&self, generation: u64) -> String {
        format!(
            "{{\"type\":\"input-state\",\"generation\":{},\"dualInput\":{},\"gameMode\":{},\"gamepad\":{},\"activePads\":{},\"lockOnDisconnect\":false,\"capabilities\":{}}}",
            generation, self.dual_on, self.game_on, self.gamepad_on,
            self.pads.active_count(), self.caps.to_json()
        )
    }
}

// ------------------------------------------------------------ Windows impl
#[cfg(windows)]
pub struct WindowsBackend {
    loop_thread: Option<std::thread::JoinHandle<()>>,
    done_rx: Option<std::sync::mpsc::Receiver<()>>,
}

#[cfg(windows)]
impl WindowsBackend {
    pub fn new() -> Self { Self { loop_thread: None, done_rx: None } }
}

#[cfg(windows)]
impl InputBackend for WindowsBackend {
    fn start_dual(&mut self) -> Result<(), String> {
        if self.loop_thread.is_some() { return Ok(()); }
        crate::windows::restore_after_crash();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        // start() must run on the same thread as run_loop() (hook/overlay
        // owner thread); ready is reported only after hooks are installed,
        // so capability/state never claim dual-input before it exists.
        let handle = std::thread::spawn(move || {
            match crate::windows::start() {
                Ok(()) => {
                    let _ = ready_tx.send(Ok(()));
                    crate::windows::run_loop();
                }
                Err(e) => { let _ = ready_tx.send(Err(e)); }
            }
            let _ = done_tx.send(());
        });
        match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Ok(())) => {
                self.loop_thread = Some(handle);
                self.done_rx = Some(done_rx);
                Ok(())
            }
            Ok(Err(e)) => {
                // start() failed half-way: make sure nothing (overlay,
                // one hook) is left installed, and reap the thread.
                crate::windows::cleanup();
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                // Thread may still finish start() after we give up; force
                // cleanup so hooks/overlay never run while the controller
                // believes dual-input is off.
                crate::windows::cleanup();
                Err("dual-input start timeout".into())
            }
        }
    }

    fn stop_dual(&mut self) {
        crate::windows::cleanup(); // release held, unhook, restore cursor
        if let Some(rx) = self.done_rx.take() {
            // Bounded wait: never hang disconnect on a stalled loop thread.
            let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
        }
        if let Some(h) = self.loop_thread.take() {
            if h.is_finished() { let _ = h.join(); }
            // else: detached; watchdog/emergency cleanup already ran and the
            // next start_dual re-installs hooks (cleaned flag reset there).
        }
    }

    fn handle(&mut self, ev: RemoteEvent) -> Decision {
        crate::windows::handle_remote(crate::windows::current_generation(), ev)
    }
    fn enter_game(&mut self, controller: SeatId) { crate::windows::enter_game_mode(controller); }
    fn exit_game(&mut self) { crate::windows::exit_game_mode(); }
    fn path_switch(&mut self) { crate::windows::on_path_switch(); }
}

/// Probe the real host. Interactive-session check: Session 0 (service)
/// cannot hook/inject the user desktop, so it must not claim capability.
#[cfg(windows)]
pub fn probe_host(gamepad_driver_consented: bool) -> HostProbe {
    HostProbe {
        windows_interactive: crate::windows::in_interactive_session(),
        vigem_compiled: cfg!(feature = "vigem"),
        gamepad_driver_consented,
    }
}

#[cfg(not(windows))]
pub fn probe_host(_gamepad_driver_consented: bool) -> HostProbe {
    HostProbe::default()
}
