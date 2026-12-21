use remote_input_mux::core::{Decision, Point, RemoteEvent, SeatId, TextCommit};
use remote_input_mux::gamepad::{PadState, VirtualPad};
use remote_input_mux::integration::{
    Capabilities, HostProbe, InputBackend, Permission, SessionController,
};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
struct FakeBackend {
    log: Rc<RefCell<Vec<&'static str>>>,
    defer_text: bool,
}
impl InputBackend for FakeBackend {
    fn start_dual(&mut self) -> Result<(), String> { self.log.borrow_mut().push("start"); Ok(()) }
    fn stop_dual(&mut self) { self.log.borrow_mut().push("stop-release"); }
    fn handle(&mut self, ev: RemoteEvent) -> Decision {
        if self.defer_text && matches!(ev, RemoteEvent::Text(_)) {
            Decision::Defer("lease")
        } else { Decision::InjectKey }
    }
    fn enter_game(&mut self, _c: SeatId) { self.log.borrow_mut().push("game-on"); }
    fn exit_game(&mut self) { self.log.borrow_mut().push("game-off-release"); }
    fn path_switch(&mut self) { self.log.borrow_mut().push("path-switch-release"); }
}

#[derive(Default)]
struct FakePad { neutral_seen: Rc<RefCell<bool>> }
impl VirtualPad for FakePad {
    fn update(&mut self, s: PadState) -> Result<(), String> {
        if s.is_neutral() { *self.neutral_seen.borrow_mut() = true; }
        Ok(())
    }
    fn remove(&mut self) {}
}

fn probe_ok() -> HostProbe {
    HostProbe { windows_interactive: true, vigem_compiled: true, gamepad_driver_consented: true }
}
fn ctl(perm: Permission) -> (SessionController<FakeBackend, FakePad>, Rc<RefCell<Vec<&'static str>>>) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let backend = FakeBackend { log: log.clone(), defer_text: false };
    (SessionController::new(backend, probe_ok(), perm), log)
}

#[test]
fn capability_only_from_probe_never_from_config() {
    let caps = Capabilities::from_probe(HostProbe::default());
    assert!(!caps.dual_input.supported && !caps.gamepad.supported);
    let no_consent = Capabilities::from_probe(HostProbe {
        windows_interactive: true, vigem_compiled: true, gamepad_driver_consented: false });
    assert!(no_consent.dual_input.supported);
    assert!(!no_consent.gamepad.supported);
    assert!(no_consent.to_json().contains("\"dualInput\":{\"supported\":true"));
}

#[test]
fn hooks_start_only_when_dual_enabled_and_stop_releases() {
    let (mut c, log) = ctl(Permission::Control);
    assert!(log.borrow().is_empty(), "idle must not start hooks");
    assert!(c.submit(c.generation(), RemoteEvent::Move { pos: Point { x: 1, y: 1 } }).is_err());
    c.set_dual(true).unwrap();
    assert_eq!(*log.borrow(), vec!["start"]);
    let gen = c.generation();
    c.set_dual(false).unwrap();
    assert_eq!(*log.borrow(), vec!["start", "stop-release"]);
    assert_ne!(c.generation(), gen, "disable bumps generation");
    assert!(!c.lock_on_disconnect());
}

#[test]
fn guest_view_cannot_enable_or_inject() {
    let (mut c, log) = ctl(Permission::View);
    assert!(c.set_dual(true).is_err());
    assert!(c.set_gamepad(true).is_err());
    assert!(log.borrow().is_empty());
}

#[test]
fn game_requires_dual_and_blocks_ime_text() {
    let (mut c, _log) = ctl(Permission::Control);
    assert!(c.set_game(true).is_err());
    c.set_dual(true).unwrap();
    c.set_game(true).unwrap();
    let g = c.generation();
    assert!(c.submit(g, RemoteEvent::Text(TextCommit { text: "ế".into() })).is_err());
    c.set_game(false).unwrap();
    assert!(c.submit(g, RemoteEvent::Text(TextCommit { text: "ế".into() })).is_ok());
}

#[test]
fn stale_generation_and_queue_coalesce_and_backpressure() {
    let (mut c, _log) = ctl(Permission::Control);
    c.set_dual(true).unwrap();
    let g = c.generation();
    assert!(c.submit(g + 9, RemoteEvent::Move { pos: Point::default() }).is_err());
    for i in 0..50 {
        c.submit(g, RemoteEvent::Move { pos: Point { x: i, y: i } }).unwrap();
    }
    assert_eq!(c.queued(), 1, "moves coalesce to newest");
    c.path_switch();
    assert_eq!(c.queued(), 0);
    assert!(c.submit(g, RemoteEvent::Move { pos: Point::default() }).is_err(), "old path stale");
}

#[test]
fn deferred_text_returned_not_injected() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let backend = FakeBackend { log, defer_text: true };
    let mut c: SessionController<FakeBackend, FakePad> =
        SessionController::new(backend, probe_ok(), Permission::Control);
    c.set_dual(true).unwrap();
    let g = c.generation();
    c.submit(g, RemoteEvent::Text(TextCommit { text: "한".into() })).unwrap();
    let deferred = c.drain();
    assert_eq!(deferred.len(), 1);
}

#[test]
fn gamepad_lazy_create_and_disconnect_neutral_no_lock() {
    let (mut c, log) = ctl(Permission::Control);
    c.set_dual(true).unwrap();
    c.set_gamepad(true).unwrap();
    assert_eq!(c.active_pads(), 0, "no pad until real client pad");
    let neutral = Rc::new(RefCell::new(false));
    let n2 = neutral.clone();
    let g = c.generation();
    let mut state = PadState::neutral();
    state.buttons = 0x1000;
    c.pad_update(g, 0, state, move || Ok(FakePad { neutral_seen: n2.clone() })).unwrap();
    assert_eq!(c.active_pads(), 1);
    c.disconnect();
    assert_eq!(c.active_pads(), 0);
    assert!(*neutral.borrow(), "neutral report before unplug");
    assert!(log.borrow().contains(&"stop-release"));
    assert!(!c.lock_on_disconnect());
    // idempotent
    c.disconnect();
}

#[test]
fn gamepad_connect_failure_downgrades_capability() {
    let (mut c, _log) = ctl(Permission::Control);
    c.set_gamepad(true).unwrap();
    let g = c.generation();
    let err = c.pad_update(g, 0, PadState::neutral(), || {
        Err::<FakePad, String>("ViGEmBus connect: not found".into())
    });
    assert!(err.is_err());
    assert!(!c.capabilities().gamepad.supported);
    assert!(!c.gamepad_on());
}
