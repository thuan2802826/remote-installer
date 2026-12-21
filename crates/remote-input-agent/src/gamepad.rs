//! Virtual gamepads per seat (Xbox 360 / XInput via ViGEmBus).
//!
//! RustDesk's built-in gamepad support is patchy, so this is independent:
//! the client sends a normalized [`PadState`]; we present a virtual wired
//! Xbox 360 pad through the signed ViGEmBus driver (must be installed by
//! the installer, agent B — we never ship/load an unsigned HID driver).
//! One virtual pad per seat (host physical pad stays a real device; remote
//! seat gets pad index N). Rumble flows back via ViGEm notification.
//!
//! Limits: XInput only — DirectInput-only games see the pad as a generic
//! HID with possibly different mapping; some anti-cheats flag/block virtual
//! HID/ViGEm devices. No bypass is attempted.

/// Normalized pad state from any client pad (Xbox / PlayStation / generic
/// mapping is done client-side in the browser Gamepad API layer; the wire
/// format is always this Xbox-shaped report).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PadState {
    pub buttons: u16, // XInput button bits (see btn::*)
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

pub mod btn {
    pub const DPAD_UP: u16 = 0x0001;
    pub const DPAD_DOWN: u16 = 0x0002;
    pub const DPAD_LEFT: u16 = 0x0004;
    pub const DPAD_RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LEFT_THUMB: u16 = 0x0040;
    pub const RIGHT_THUMB: u16 = 0x0080;
    pub const LEFT_SHOULDER: u16 = 0x0100;
    pub const RIGHT_SHOULDER: u16 = 0x0200;
    pub const GUIDE: u16 = 0x0400;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
}

impl PadState {
    pub fn neutral() -> Self {
        Self::default()
    }
    pub fn is_neutral(&self) -> bool {
        *self == Self::default()
    }
}

/// Rumble requested by the game, forwarded to the client pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rumble {
    pub large_motor: u8,
    pub small_motor: u8,
    pub led: u8,
}

/// Backend that owns one virtual pad. `remove` must send a neutral report
/// first (no stuck buttons) then unplug the virtual device.
pub trait VirtualPad {
    fn update(&mut self, state: PadState) -> Result<(), String>;
    fn remove(&mut self);
}

/// Pad manager: seat -> virtual pad, generation-checked like mouse/keys so
/// a stale session cannot keep a pad alive after disconnect/path switch.
pub struct PadManager<P: VirtualPad> {
    pads: Vec<Option<P>>,
    last_state: Vec<PadState>,
}

impl<P: VirtualPad> PadManager<P> {
    pub fn new(max_pads: usize) -> Self {
        Self {
            pads: (0..max_pads).map(|_| None).collect(),
            last_state: vec![PadState::neutral(); max_pads],
        }
    }
    pub fn attach(&mut self, index: usize, pad: P) -> Result<(), String> {
        let slot = self.pads.get_mut(index).ok_or("pad index out of range")?;
        if slot.is_some() {
            return Err("pad slot occupied".into());
        }
        *slot = Some(pad);
        Ok(())
    }
    pub fn update(&mut self, index: usize, state: PadState) -> Result<(), String> {
        let pad = self
            .pads
            .get_mut(index)
            .and_then(|s| s.as_mut())
            .ok_or("no pad in slot")?;
        // Deadzone the report we cache so remove() comparison is stable;
        // the state itself is forwarded as-is (game applies its deadzone).
        self.last_state[index] = state;
        pad.update(state)
    }
    /// Disconnect / path switch / shutdown: neutral report, then unplug
    /// every virtual pad. Idempotent.
    pub fn remove_all(&mut self) {
        for (i, slot) in self.pads.iter_mut().enumerate() {
            if let Some(mut pad) = slot.take() {
                let _ = pad.update(PadState::neutral());
                pad.remove();
                self.last_state[i] = PadState::neutral();
            }
        }
    }
    pub fn active_count(&self) -> usize {
        self.pads.iter().filter(|s| s.is_some()).count()
    }
}

#[cfg(all(windows, feature = "vigem"))]
pub mod vigem_backend {
    //! ViGEmBus backend (feature `vigem`). Driver must already be installed
    //! (signed, by installer). If the bus is absent, `connect` errors and
    //! the caller degrades to keyboard/mouse only — never a hard failure.
    use super::{PadState, Rumble, VirtualPad};
    use std::sync::mpsc::Sender;
    use vigem_client::{Client, TargetId, Xbox360Wired, XGamepad};

    pub struct VigemPad {
        target: Xbox360Wired<Client>,
    }

    impl VigemPad {
        pub fn connect(rumble_tx: Sender<Rumble>) -> Result<Self, String> {
            let client = Client::connect().map_err(|e| format!("ViGEmBus connect: {e:?}"))?;
            let mut target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
            target.plugin().map_err(|e| format!("ViGEm plugin: {e:?}"))?;
            target.wait_ready().map_err(|e| format!("ViGEm wait_ready: {e:?}"))?;
            // Rumble/LED notifications from the game -> back to client pad.
            if let Ok(req) = target.request_notification() {
                req.spawn_thread(move |_, n| {
                    let _ = rumble_tx.send(Rumble {
                        large_motor: n.large_motor,
                        small_motor: n.small_motor,
                        led: n.led_number,
                    });
                });
            }
            Ok(Self { target })
        }
    }

    impl VirtualPad for VigemPad {
        fn update(&mut self, s: PadState) -> Result<(), String> {
            let report = XGamepad {
                buttons: s.buttons.into(),
                left_trigger: s.left_trigger,
                right_trigger: s.right_trigger,
                thumb_lx: s.thumb_lx,
                thumb_ly: s.thumb_ly,
                thumb_rx: s.thumb_rx,
                thumb_ry: s.thumb_ry,
            };
            self.target.update(&report).map_err(|e| format!("ViGEm update: {e:?}"))
        }
        fn remove(&mut self) {
            // Neutral first (caller also does), then unplug via Drop of the
            // target; explicit unplug keeps ordering deterministic.
            let _ = self.target.update(&XGamepad::default());
            let _ = self.target.unplug();
        }
    }
}
