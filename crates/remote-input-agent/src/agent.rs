//! Host input agent transport logic shared by the stdin (local broker) and
//! WebSocket relay (`wss://…/api/host/input-ws`) front-ends.
//!
//! Contract (see TRANSPORT.md):
//! - The agent is resident in the interactive user session and dials OUT.
//!   First WS message: `{type:"host-auth",deviceId,inputToken,agentVersion,
//!   capabilities:{dualInput:{supported,reason},gameMode,ime,gamepad}}`.
//!   The relay answers `{type:"host-ready",generation}`; only then are
//!   commands accepted. Commands are exactly the old stdin JSON shapes
//!   (dual-input / game-mode / gamepad-enabled / event / gamepad /
//!   path-switch / disconnect / capabilities), replies are input-state /
//!   input-error / input-deferred / gamepad-rumble.
//! - Generation: the wire generation comes from host-ready and is REQUIRED
//!   before any command. A message carrying a different `generation` is
//!   rejected as stale; a message with no generation is stamped with the
//!   current wire generation by the host and forwarded into the controller
//!   under the controller's own internal generation (which additionally
//!   bumps on disable/path-switch/disconnect inside one wire session).
//! - `input-state` is emitted only when state actually changes, on an
//!   explicit capabilities/state request, on host-ready, or after a failed
//!   control command (so the web toggle can revert). Plain events never
//!   trigger a state emit. Errors/deferred/rumble are emitted as they occur.
//! - Consent is bound to the config file: `dualInput:false` (or a missing /
//!   unreadable config) means dormant — exit 0 silently. Consent is
//!   re-read from disk before every dual/gamepad enable and on reconnect,
//!   so turning it off in the installer revokes a running agent.
//! - Nothing is buffered across a reconnect: on transport loss the caller
//!   disconnects the controller (release-all, queue + coalesced move +
//!   pads dropped) and only a fresh host-ready re-arms input.

use crate::core::{Button, KeyEvent, Point, RemoteEvent, TextCommit};
use crate::gamepad::{btn, PadState, VirtualPad};
use crate::integration::{Capabilities, InputBackend, Permission, SessionController};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Hard cap for one inbound message (WS frame/message and stdin line).
/// Events are tiny; 64 KiB still fits a 512-char text commit with room.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
pub const DEFAULT_API_BASE: &str = "https://remote.serverlab.cv";
pub const INPUT_WS_PATH: &str = "/api/host/input-ws";

// ------------------------------------------------------------------ config

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub device_id: String,
    pub input_token: String,
    pub api_base: String,
    pub dual_input: bool,
    pub agent_version: Option<String>,
    pub permission: Option<Permission>,
    /// Directory the config lives in; flag + log files go beside it.
    pub dir: PathBuf,
}

pub enum ConfigLoad {
    Active(Box<AgentConfig>),
    /// Dormant: caller exits 0 without printing anything. Reason is for
    /// the local log file only (never contains the token).
    Dormant(String),
}

pub fn load_config(path: &Path) -> ConfigLoad {
    let raw = match std::fs::read_to_string(path) {
        Ok(r) => r,
        Err(e) => return ConfigLoad::Dormant(format!("config unreadable: {e}")),
    };
    parse_config(&raw, path)
}

pub fn parse_config(raw: &str, path: &Path) -> ConfigLoad {
    let v: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => return ConfigLoad::Dormant(format!("config bad json: {e}")),
    };
    if v.get("dualInput").and_then(Value::as_bool) != Some(true) {
        return ConfigLoad::Dormant("dualInput not consented in config".into());
    }
    let device_id = v.get("deviceId").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let input_token = v.get("inputToken").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if device_id.is_empty() || input_token.is_empty() {
        return ConfigLoad::Dormant("config missing deviceId/inputToken".into());
    }
    let api_base = v
        .get("apiBase")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_API_BASE)
        .to_string();
    let permission = match v.get("permission").and_then(Value::as_str) {
        Some("view") => Some(Permission::View),
        Some("control") => Some(Permission::Control),
        _ => None,
    };
    ConfigLoad::Active(Box::new(AgentConfig {
        device_id,
        input_token,
        api_base,
        dual_input: true,
        agent_version: v
            .get("agentVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        permission,
        dir: path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from(".")),
    }))
}

/// Re-read consent from disk (installer may have flipped dualInput off, or
/// rotated the token/device). Returns the fresh config when still active.
pub fn reload_config(path: &Path) -> ConfigLoad {
    load_config(path)
}

/// `https://host` -> `wss://host/api/host/input-ws`; `http://` -> `ws://`
/// (local mock); a base already ending in the WS path is used as-is.
pub fn ws_url(api_base: &str) -> String {
    let base = api_base.trim().trim_end_matches('/');
    if base.ends_with(INPUT_WS_PATH) {
        return base.to_string();
    }
    let swapped = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    format!("{swapped}{INPUT_WS_PATH}")
}

pub fn auth_message(cfg: &AgentConfig, caps: &Capabilities, compiled_version: &str) -> Value {
    let caps_v: Value = serde_json::from_str(&caps.to_json()).unwrap_or(json!({}));
    json!({
        "type": "host-auth",
        "deviceId": cfg.device_id,
        "inputToken": cfg.input_token,
        "agentVersion": cfg.agent_version.as_deref().unwrap_or(compiled_version),
        "capabilities": caps_v,
    })
}

// ------------------------------------------------------------------ backoff

/// Reconnect delay for attempt N (0-based): 1s doubling to a 60s cap,
/// ±25% jitter. `jitter_frac` in [0,1) is supplied by the caller (clock /
/// pid entropy — no rand dependency for one number).
pub fn backoff_delay(attempt: u32, jitter_frac: f64) -> Duration {
    let base = (1u64 << attempt.min(6)).min(60) as f64; // 1,2,4,…,60
    let j = jitter_frac.clamp(0.0, 0.999);
    let scaled = base * (0.75 + 0.5 * j);
    Duration::from_millis((scaled * 1000.0) as u64)
}

// ------------------------------------------------------------------ flag

/// `input-active` flag beside the config: present while a client is
/// actually controlling (dual-input on), so the updater never swaps the
/// exe mid-session. Removed on dual-off / disconnect / shutdown / drop.
pub struct FlagFile {
    path: PathBuf,
    present: bool,
}

impl FlagFile {
    pub fn new(dir: &Path) -> Self {
        Self { path: dir.join("input-active"), present: false }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Remove a stale flag left by a crashed previous instance. Call only
    /// after the single-instance lock is held.
    pub fn clear_stale(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        self.present = false;
    }
    pub fn set_active(&mut self, active: bool, generation: u64) {
        if active && !self.present {
            let body = format!("pid={}\ngeneration={}\n", std::process::id(), generation);
            if std::fs::write(&self.path, body).is_ok() {
                self.present = true;
            }
        } else if !active && self.present {
            let _ = std::fs::remove_file(&self.path);
            self.present = false;
        }
    }
}

impl FlagFile {
    /// Refresh mtime while active so the updater's freshness check
    /// (<10 min) stays true through long sessions.
    pub fn touch(&mut self, generation: u64) {
        if self.present {
            let body = format!("pid={}\ngeneration={}\n", std::process::id(), generation);
            let _ = std::fs::write(&self.path, body);
        }
    }
}

impl Drop for FlagFile {
    fn drop(&mut self) {
        if self.present {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

// ------------------------------------------------------------------ parsing
// All numeric fields are clamped/rejected here: a hostile or buggy client
// must not wrap a vk (0x10041 -> 'A'), teleport the overlay to i32::MAX, or
// flood with absurd wheel deltas.

fn clamp_i64(v: Option<&Value>, lo: i64, hi: i64) -> i64 {
    v.and_then(Value::as_i64).unwrap_or(0).clamp(lo, hi)
}

fn point_of(v: &Value) -> Point {
    // Virtual-screen coordinates: generous for multi-monitor 8K, bounded
    // so SetCursorPos/overlay math can never overflow.
    Point {
        x: clamp_i64(v.get("x"), -32_768, 65_535) as i32,
        y: clamp_i64(v.get("y"), -32_768, 65_535) as i32,
    }
}

pub fn button_of(v: &Value) -> Option<Button> {
    match v.as_str() {
        Some("left") => Some(Button::Left),
        Some("right") => Some(Button::Right),
        Some("middle") => Some(Button::Middle),
        Some("x1") => Some(Button::X1),
        Some("x2") => Some(Button::X2),
        _ => match v.as_i64() {
            Some(0) => Some(Button::Left),
            Some(1) => Some(Button::Middle),
            Some(2) => Some(Button::Right),
            Some(3) => Some(Button::X1),
            Some(4) => Some(Button::X2),
            _ => None,
        },
    }
}

/// Browser KeyboardEvent.code -> Windows virtual-key (common subset; the
/// client may also send explicit vk/scan which take precedence).
pub fn vk_of_code(code: &str) -> Option<u16> {
    let vk = match code {
        "Escape" => 0x1B, "Enter" | "NumpadEnter" => 0x0D, "Backspace" => 0x08,
        "Tab" => 0x09, "Space" => 0x20, "ShiftLeft" => 0xA0, "ShiftRight" => 0xA1,
        "ControlLeft" => 0xA2, "ControlRight" => 0xA3, "AltLeft" => 0xA4,
        "AltRight" => 0xA5, "MetaLeft" => 0x5B, "MetaRight" => 0x5C,
        "ArrowLeft" => 0x25, "ArrowUp" => 0x26, "ArrowRight" => 0x27,
        "ArrowDown" => 0x28, "Home" => 0x24, "End" => 0x23, "PageUp" => 0x21,
        "PageDown" => 0x22, "Delete" => 0x2E, "Insert" => 0x2D,
        "CapsLock" => 0x14, "Semicolon" => 0xBA, "Equal" => 0xBB,
        "Comma" => 0xBC, "Minus" => 0xBD, "Period" => 0xBE, "Slash" => 0xBF,
        "Backquote" => 0xC0, "BracketLeft" => 0xDB, "Backslash" => 0xDC,
        "BracketRight" => 0xDD, "Quote" => 0xDE,
        _ => {
            if let Some(rest) = code.strip_prefix("Key") {
                let c = rest.chars().next()?;
                if rest.len() == 1 && c.is_ascii_uppercase() { return Some(c as u16); }
                return None;
            }
            if let Some(rest) = code.strip_prefix("Digit") {
                let c = rest.chars().next()?;
                if rest.len() == 1 && c.is_ascii_digit() { return Some(c as u16); }
                return None;
            }
            if let Some(rest) = code.strip_prefix('F') {
                if let Ok(n) = rest.parse::<u16>() {
                    if (1..=24).contains(&n) { return Some(0x70 + n - 1); }
                }
            }
            return None;
        }
    };
    Some(vk)
}

pub fn parse_event(v: &Value) -> Option<RemoteEvent> {
    match v.get("kind").and_then(Value::as_str)? {
        "move" => Some(RemoteEvent::Move { pos: point_of(v) }),
        "move-relative" => Some(RemoteEvent::MoveRelative {
            dx: clamp_i64(v.get("dx"), -2000, 2000) as i32,
            dy: clamp_i64(v.get("dy"), -2000, 2000) as i32,
        }),
        "button" => Some(RemoteEvent::Button {
            button: button_of(v.get("button")?)?,
            down: v.get("down").and_then(Value::as_bool).unwrap_or(false),
            pos: point_of(v),
        }),
        "wheel" => Some(RemoteEvent::Wheel {
            delta_y: clamp_i64(v.get("deltaY"), -12_000, 12_000) as i32,
            delta_x: clamp_i64(v.get("deltaX"), -12_000, 12_000) as i32,
            pos: point_of(v),
        }),
        "key" => {
            // Explicit vk must be a real VK byte (1..=0xFE); anything wider
            // is rejected, never truncated into a different key.
            let vk = match v.get("vk") {
                Some(raw) => {
                    let n = raw.as_u64()?;
                    if n == 0 || n > 0xFE { return None; }
                    n as u16
                }
                None => v.get("code").and_then(Value::as_str).and_then(vk_of_code)?,
            };
            Some(RemoteEvent::Key(KeyEvent {
                vk,
                scan: clamp_i64(v.get("scan"), 0, 0xFFFF) as u16,
                down: v.get("down").and_then(Value::as_bool).unwrap_or(false),
                extended: v.get("extended").and_then(Value::as_bool).unwrap_or(false),
            }))
        }
        "text" => Some(RemoteEvent::Text(TextCommit {
            text: v.get("text").and_then(Value::as_str).unwrap_or("").chars().take(512).collect(),
        })),
        "composition" => Some(RemoteEvent::Composition {
            active: v.get("active").and_then(Value::as_bool).unwrap_or(false),
        }),
        _ => None,
    }
}

/// Browser Gamepad API standard mapping -> XInput-shaped PadState.
pub fn parse_pad(v: &Value) -> PadState {
    let buttons = v.get("buttons").and_then(Value::as_array);
    let pressed = |i: usize| -> f64 {
        buttons.and_then(|b| b.get(i)).map(|b| {
            // Accept both {pressed,value} objects and bare numbers.
            b.as_f64().unwrap_or_else(|| {
                b.get("value").and_then(Value::as_f64)
                    .unwrap_or(if b.get("pressed").and_then(Value::as_bool).unwrap_or(false) { 1.0 } else { 0.0 })
            })
        }).unwrap_or(0.0).clamp(0.0, 1.0)
    };
    let axes = v.get("axes").and_then(Value::as_array);
    let axis = |i: usize| {
        axes.and_then(|a| a.get(i)).and_then(Value::as_f64).unwrap_or(0.0).clamp(-1.0, 1.0)
    };
    let mut bits: u16 = 0;
    for (i, bit) in [
        (0, btn::A), (1, btn::B), (2, btn::X), (3, btn::Y),
        (4, btn::LEFT_SHOULDER), (5, btn::RIGHT_SHOULDER),
        (8, btn::BACK), (9, btn::START), (10, btn::LEFT_THUMB),
        (11, btn::RIGHT_THUMB), (12, btn::DPAD_UP), (13, btn::DPAD_DOWN),
        (14, btn::DPAD_LEFT), (15, btn::DPAD_RIGHT), (16, btn::GUIDE),
    ] {
        if pressed(i) > 0.5 { bits |= bit; }
    }
    let thumb = |x: f64| (x * 32767.0) as i16;
    PadState {
        buttons: bits,
        left_trigger: (pressed(6) * 255.0) as u8,
        right_trigger: (pressed(7) * 255.0) as u8,
        thumb_lx: thumb(axis(0)),
        thumb_ly: thumb(-axis(1)),
        thumb_rx: thumb(axis(2)),
        thumb_ry: thumb(-axis(3)),
    }
}

// ------------------------------------------------------------------ handle

#[derive(Debug, Default)]
pub struct Outcome {
    pub replies: Vec<Value>,
    /// Clean shutdown requested ({type:"shutdown"}): release-all, exit 0.
    pub shutdown: bool,
    /// Consent was revoked in config: release-all, go dormant (exit 0).
    pub consent_revoked: bool,
    /// A host-ready just armed a (new) wire session.
    pub session_armed: bool,
}

/// Transport-side session state: the wire generation from host-ready.
/// `require_generation` is true on the WS relay (commands before
/// host-ready are rejected); the stdin broker path keeps its old behaviour
/// (generation optional, controller generation used directly).
#[derive(Debug, Default)]
pub struct WireSession {
    pub generation: Option<u64>,
    pub require_generation: bool,
}

impl WireSession {
    pub fn ws() -> Self {
        Self { generation: None, require_generation: true }
    }
    pub fn stdin() -> Self {
        Self { generation: None, require_generation: false }
    }
    /// Transport lost: forget the wire generation. Nothing queued under it
    /// may inject after reconnect — the caller also disconnects the
    /// controller, which drops its queue/coalesced move/pads.
    pub fn reset(&mut self) {
        self.generation = None;
    }
    fn report_generation<B: InputBackend, P: VirtualPad>(
        &self,
        ctl: &SessionController<B, P>,
    ) -> u64 {
        self.generation.unwrap_or_else(|| ctl.generation())
    }
    pub fn state_value<B: InputBackend, P: VirtualPad>(
        &self,
        ctl: &SessionController<B, P>,
    ) -> Value {
        serde_json::from_str(&ctl.state_json_with_generation(self.report_generation(ctl)))
            .unwrap_or(json!({}))
    }
}

/// Handle one inbound command message. `consent_ok` re-reads the config
/// consent (WS mode) / returns true (stdin broker already gated launch).
/// `pad_factory` creates the virtual pad lazily on first real pad state.
pub fn handle_msg<B: InputBackend, P: VirtualPad>(
    ctl: &mut SessionController<B, P>,
    wire: &mut WireSession,
    v: &Value,
    consent_ok: &dyn Fn() -> bool,
    pad_factory: &mut dyn FnMut() -> Result<P, String>,
) -> Outcome {
    let mut out = Outcome::default();
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    let sig_before = ctl.state_json();
    let mut force_state = false;
    let mut control_cmd = false;

    // host-ready (re)arms the wire session; may also carry a permission
    // downgrade (revoke) which releases everything via set_permission.
    if ty == "host-ready" {
        match v.get("generation").and_then(Value::as_u64) {
            Some(g) => {
                wire.generation = Some(g);
                if let Some(p) = v.get("permission").and_then(Value::as_str) {
                    ctl.set_permission(if p == "view" { Permission::View } else { Permission::Control });
                }
                out.session_armed = true;
                force_state = true;
            }
            None => out.replies.push(json!({"type":"input-error","error":"host_ready_without_generation"})),
        }
        if force_state {
            out.replies.push(wire.state_value(ctl));
        }
        return out;
    }

    if ty == "shutdown" {
        ctl.disconnect(); // release-all before exit
        out.shutdown = true;
        out.replies.push(wire.state_value(ctl));
        return out;
    }

    // Generation gate. disconnect is always honoured (release is safe);
    // capabilities/state are read-only. Everything else must belong to
    // the current wire session when it carries a generation, and on the
    // WS relay nothing is accepted before host-ready at all.
    let read_only = matches!(ty, "capabilities" | "state");
    if wire.require_generation && wire.generation.is_none() && ty != "disconnect" {
        out.replies.push(json!({"type":"input-error","error":"not_ready"}));
        return out;
    }
    if !read_only && ty != "disconnect" {
        if let Some(g) = v.get("generation") {
            let current = wire.report_generation(ctl);
            if g.as_u64() != Some(current) {
                out.replies.push(json!({"type":"input-error","error":"stale_generation",
                    "generation": current}));
                return out;
            }
        }
    }
    // Forward into the controller under ITS current generation: a message
    // with no generation gets the current one attached here, per contract.
    let gen = ctl.generation();

    let result: Result<(), String> = match ty {
        "capabilities" | "state" => {
            force_state = true;
            Ok(())
        }
        "dual-input" | "game-mode" | "gamepad-enabled" => {
            control_cmd = true;
            let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            if enabled && ty != "game-mode" && !consent_ok() {
                out.consent_revoked = true;
                Err("dual_input_not_consented".into())
            } else {
                match ty {
                    "dual-input" => ctl.set_dual(enabled),
                    "game-mode" => ctl.set_game(enabled),
                    _ => ctl.set_gamepad(enabled),
                }
            }
        }
        "event" => match v.get("event").and_then(parse_event) {
            Some(ev) => ctl.submit(gen, ev).map(|_| {
                let deferred = ctl.drain();
                if !deferred.is_empty() {
                    // IME/text lease held by host seat: not injected.
                    // Transport may resend after ~200ms (safe: Defer
                    // means nothing was typed into the host).
                    out.replies.push(json!({"type":"input-deferred",
                        "count": deferred.len(),
                        "generation": wire.report_generation(ctl)}));
                }
            }),
            None => Err("bad_event".into()),
        },
        "gamepad" => {
            let index = v.get("index").and_then(Value::as_u64).unwrap_or(0);
            if index >= 4 {
                Err("bad_pad_index".into())
            } else if v.get("connected").and_then(Value::as_bool) == Some(false) {
                ctl.pad_disconnect(index as usize);
                Ok(())
            } else {
                let state = parse_pad(v);
                ctl.pad_update(gen, index as usize, state, &mut *pad_factory)
            }
        }
        "path-switch" => {
            control_cmd = true;
            ctl.path_switch();
            Ok(())
        }
        "disconnect" => {
            control_cmd = true;
            ctl.disconnect(); // release-all; wire session stays armed for
                              // the next client only if relay re-readies it
            Ok(())
        }
        _ => Err("unknown_type".into()),
    };

    if let Err(e) = result {
        out.replies.push(json!({"type":"input-error","error":e,
            "generation": wire.report_generation(ctl)}));
        // Failed control command: also report state so the web toggle
        // reverts to truth. Event/gamepad errors stay single-message.
        if control_cmd {
            force_state = true;
        }
    }
    if force_state || ctl.state_json() != sig_before {
        out.replies.push(wire.state_value(ctl));
    }
    out
}
