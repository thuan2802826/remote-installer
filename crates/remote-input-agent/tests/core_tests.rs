use remote_input_mux::core::*;
use remote_input_mux::gamepad::{btn, PadManager, PadState, VirtualPad};

fn mux() -> Multiplexer {
    Multiplexer::new(MultiplexerConfig::default())
}
fn click(m: &mut Multiplexer, gen: u64, window: usize, now: u64) -> Decision {
    m.remote_event(
        gen,
        RemoteEvent::Button { button: Button::Left, down: true, pos: Point { x: 10, y: 10 } },
        Some(window),
        now,
    )
}
fn release(m: &mut Multiplexer, gen: u64, now: u64) {
    m.remote_event(
        gen,
        RemoteEvent::Button { button: Button::Left, down: false, pos: Point { x: 10, y: 10 } },
        None,
        now,
    );
}

#[test]
fn remote_move_is_overlay_only() {
    let mut m = mux();
    let g = m.generation();
    assert_eq!(
        m.remote_event(g, RemoteEvent::Move { pos: Point { x: 5, y: 6 } }, None, 0),
        Decision::OverlayOnly
    );
    assert_eq!(m.remote_pos(), Point { x: 5, y: 6 });
}

#[test]
fn click_steers_and_claims_window() {
    let mut m = mux();
    let g = m.generation();
    match click(&mut m, g, 42, 0) {
        Decision::SteerAndInject { window, hold, .. } => {
            assert_eq!(window, Some(42));
            assert!(hold);
        }
        d => panic!("{d:?}"),
    }
    assert_eq!(m.seat_window(SeatId::Remote), Some(42));
}

#[test]
fn drag_guard_blocks_other_seat() {
    let mut m = mux();
    let g = m.generation();
    // Host dragging -> remote click rejected.
    m.host_clicked(7, Button::Left, true, 0);
    assert!(matches!(click(&mut m, g, 42, 10), Decision::Reject(_)));
    m.host_clicked(7, Button::Left, false, 20);
    // Remote dragging -> host click does not take steering ownership,
    // remote move steers (drag follow), button-up always delivered.
    click(&mut m, g, 42, 30);
    assert!(!m.host_clicked(7, Button::Left, true, 40));
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Move { pos: Point { x: 1, y: 1 } }, None, 50),
        Decision::SteerAndInject { hold: true, .. }
    ));
    release(&mut m, g, 60);
    assert_eq!(
        m.remote_event(g, RemoteEvent::Move { pos: Point { x: 1, y: 1 } }, None, 70),
        Decision::OverlayOnly
    );
}

#[test]
fn stale_generation_and_rate_limit() {
    let mut m = Multiplexer::new(MultiplexerConfig { burst: 3, max_events_per_sec: 1, ..Default::default() });
    let g = m.generation();
    assert!(matches!(
        m.remote_event(g + 99, RemoteEvent::Move { pos: Point::default() }, None, 0),
        Decision::Reject("stale generation")
    ));
    for i in 0..3 {
        assert_eq!(
            m.remote_event(g, RemoteEvent::Move { pos: Point::default() }, None, i),
            Decision::OverlayOnly
        );
    }
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Move { pos: Point::default() }, None, 4),
        Decision::Reject("rate limited")
    ));
}

#[test]
fn keyboard_steering_requires_owned_foreground_window() {
    let mut m = mux();
    let g = m.generation();
    let key = RemoteEvent::Key(KeyEvent { vk: 0x41, scan: 0x1E, down: true, extended: false });
    // No window owned yet.
    assert!(matches!(m.remote_event(g, key.clone(), None, 0), Decision::Reject(_)));
    click(&mut m, g, 42, 10);
    release(&mut m, g, 20);
    // Owned + foreground (click set both) -> inject.
    assert_eq!(m.remote_event(g, key.clone(), None, 30), Decision::InjectKey);
    // Host switches foreground elsewhere -> defer, do not yank focus.
    m.set_foreground(Some(7));
    assert!(matches!(m.remote_event(g, key, None, 40), Decision::Defer(_)));
    // Key-up always delivered (no stuck keys).
    let up = RemoteEvent::Key(KeyEvent { vk: 0x41, scan: 0x1E, down: false, extended: false });
    assert_eq!(m.remote_event(g, up, None, 50), Decision::InjectKey);
}

#[test]
fn ime_text_commit_rules() {
    let mut m = mux();
    let g = m.generation();
    click(&mut m, g, 42, 0);
    release(&mut m, g, 10);
    // Vietnamese committed text passes.
    assert_eq!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "tiếng Việt".into() }), None, 20),
        Decision::InjectText
    );
    // Control chars rejected; overlong rejected.
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "a\u{0007}b".into() }), None, 30),
        Decision::Reject(_)
    ));
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "x".repeat(600) }), None, 40),
        Decision::Reject(_)
    ));
    // Composition state tracked per seat, never injected.
    assert_eq!(
        m.remote_event(g, RemoteEvent::Composition { active: true }, None, 50),
        Decision::OverlayOnly
    );
    assert!(m.ime_state(SeatId::Remote).composing);
    assert!(!m.ime_state(SeatId::Host).composing);
}

#[test]
fn same_field_lease_prevents_interleave() {
    let mut m = mux();
    let g = m.generation();
    click(&mut m, g, 42, 0);
    release(&mut m, g, 10);
    // Host types in same window (foreground=42) -> holds lease.
    m.host_typed(100);
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "안녕".into() }), None, 200),
        Decision::Defer(_)
    ));
    // After lease expiry remote can commit.
    assert_eq!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "안녕".into() }), None, 100 + 1600),
        Decision::InjectText
    );
}

#[test]
fn host_ime_guard_defers_remote_commit() {
    let mut m = mux();
    let g = m.generation();
    // Host owns window 7, remote owns 42.
    m.host_clicked(7, Button::Left, true, 0);
    m.host_clicked(7, Button::Left, false, 5);
    click(&mut m, g, 42, 10);
    release(&mut m, g, 15);
    m.set_foreground(Some(7));
    m.host_typed(1000); // host mid-composition in its window (foreground=7)
    m.set_foreground(Some(42)); // remote window foreground again, host just typed
    // Still defer briefly so steering does not break host composition.
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "中文".into() }), None, 1100),
        Decision::Defer(_)
    ));
    assert_eq!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "中文".into() }), None, 2000),
        Decision::InjectText
    );
}

#[test]
fn game_mode_exclusive_and_release_all() {
    let mut m = mux();
    let g = m.generation();
    // Relative move rejected outside game mode.
    assert!(matches!(
        m.remote_event(g, RemoteEvent::MoveRelative { dx: 5, dy: 0 }, None, 0),
        Decision::Reject(_)
    ));
    m.enter_game_mode(SeatId::Remote);
    assert_eq!(
        m.remote_event(g, RemoteEvent::MoveRelative { dx: 5, dy: -3 }, None, 10),
        Decision::InjectRelative { dx: 5, dy: -3 }
    );
    // Text/IME disabled in game.
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "x".into() }), None, 20),
        Decision::Reject(_)
    ));
    // Multi-key held simultaneously.
    for vk in [0x57u16, 0x41, 0x20] {
        // W A Space
        assert_eq!(
            m.remote_event(g, RemoteEvent::Key(KeyEvent { vk, scan: 0, down: true, extended: false }), None, 30),
            Decision::InjectKey
        );
    }
    // Exit releases everything held.
    let (keys, _buttons) = m.exit_game_mode();
    assert_eq!(keys.len(), 3);
    // Host-controlled game: remote cannot aim.
    m.enter_game_mode(SeatId::Host);
    assert!(matches!(
        m.remote_event(g, RemoteEvent::MoveRelative { dx: 5, dy: 0 }, None, 40),
        Decision::Reject(_)
    ));
}

#[test]
fn disconnect_releases_and_bumps_generation_no_lock() {
    let mut m = mux();
    let g = m.generation();
    m.enter_game_mode(SeatId::Remote);
    m.remote_event(g, RemoteEvent::Key(KeyEvent { vk: 0x10, scan: 0, down: true, extended: false }), None, 0);
    let (keys, _) = m.on_disconnect_or_path_switch();
    assert_eq!(keys, vec![0x10]);
    assert_ne!(m.generation(), g);
    assert!(!m.in_game_mode());
    // Old-path events now stale.
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Move { pos: Point::default() }, None, 10),
        Decision::Reject("stale generation")
    ));
}

#[test]
fn emergency_stop_idempotent() {
    let mut m = mux();
    let (k1, _) = m.emergency_stop();
    let (k2, _) = m.emergency_stop();
    assert!(k1.is_empty() && k2.is_empty());
    assert!(m.is_stopped());
    assert!(is_emergency_chord(true, true, true, 0x7B));
    assert!(!is_emergency_chord(true, true, false, 0x7B));
    assert!(!is_emergency_chord(true, true, true, 0x41));
}

#[test]
fn watchdog_fires_once_on_stall() {
    let mut w = Watchdog::new(2000);
    w.beat(1000);
    assert!(!w.check(2500));
    assert!(w.check(3500));
    assert!(!w.check(9000));
    w.beat(10000);
    assert!(w.check(13000));
}

#[test]
fn wheel_follows_remote_pointer() {
    let mut m = mux();
    let g = m.generation();
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Wheel { delta_y: 120, delta_x: 0, pos: Point { x: 9, y: 9 } }, Some(42), 0),
        Decision::SteerAndInject { hold: false, .. }
    ));
}

struct FakePad {
    updates: Vec<PadState>,
    removed: bool,
}
impl VirtualPad for FakePad {
    fn update(&mut self, s: PadState) -> Result<(), String> {
        self.updates.push(s);
        Ok(())
    }
    fn remove(&mut self) {
        self.removed = true;
    }
}

#[test]
fn gamepad_remove_all_neutral_then_unplug() {
    let mut pm: PadManager<FakePad> = PadManager::new(2);
    pm.attach(1, FakePad { updates: vec![], removed: false }).unwrap();
    assert!(pm.attach(1, FakePad { updates: vec![], removed: false }).is_err());
    let mut s = PadState::neutral();
    s.buttons = btn::A;
    s.left_trigger = 255;
    pm.update(1, s).unwrap();
    pm.remove_all();
    assert_eq!(pm.active_count(), 0);
    pm.remove_all(); // idempotent
}

#[test]
fn host_click_during_remote_drag_does_not_steal_steering() {
    let mut m = mux();
    let g = m.generation();
    click(&mut m, g, 42, 0); // remote drags on window 42
    assert!(!m.host_clicked(7, Button::Left, true, 10));
    // Steering model unchanged: foreground/seat windows not stolen.
    assert_eq!(m.seat_window(SeatId::Remote), Some(42));
    assert_eq!(m.seat_window(SeatId::Host), None);
    // Remote move still drag-follows; host up does not clear remote drag.
    m.host_clicked(7, Button::Left, false, 20);
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Move { pos: Point { x: 2, y: 2 } }, None, 30),
        Decision::SteerAndInject { hold: true, .. }
    ));
    release(&mut m, g, 40);
    // After release host click claims normally.
    assert!(m.host_clicked(7, Button::Left, true, 50));
    assert_eq!(m.seat_window(SeatId::Host), Some(7));
}

#[test]
fn text_lease_is_per_window_not_reset_by_other_window() {
    let mut m = mux();
    let g = m.generation();
    click(&mut m, g, 42, 0);
    release(&mut m, g, 10);
    m.set_foreground(Some(42));
    m.host_typed(100); // host lease on 42
    // Remote touching another window must not reset the lease on 42.
    m.set_foreground(Some(7));
    m.host_typed(200); // host lease on 7 too (per-window)
    m.set_foreground(Some(42));
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "x".into() }), None, 300),
        Decision::Defer(_)
    ));
    // After expiry on 42 remote can commit again.
    assert_eq!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "x".into() }), None, 100 + 1600),
        Decision::InjectText
    );
}

#[test]
fn host_typing_transfers_lease_from_remote() {
    let mut m = mux();
    let g = m.generation();
    click(&mut m, g, 42, 0);
    release(&mut m, g, 10);
    assert_eq!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "a".into() }), None, 20),
        Decision::InjectText
    ); // remote lease on 42
    m.host_typed(100); // host physically typed in foreground 42
    // Remote must now defer instead of interleaving right after host.
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "b".into() }), None, 200),
        Decision::Defer(_)
    ));
}

#[test]
fn wheel_respects_text_lease_and_drag() {
    let mut m = mux();
    let g = m.generation();
    let wheel = |m: &mut Multiplexer, w: usize, now: u64| {
        m.remote_event(
            g,
            RemoteEvent::Wheel { delta_y: 120, delta_x: 0, pos: Point { x: 9, y: 9 } },
            Some(w),
            now,
        )
    };
    m.set_foreground(Some(42));
    m.host_typed(100); // host lease on 42
    assert!(matches!(wheel(&mut m, 42, 200), Decision::Defer(_)));
    // Other window: allowed.
    assert!(matches!(wheel(&mut m, 7, 200), Decision::SteerAndInject { .. }));
    // After lease expiry: allowed on 42.
    assert!(matches!(wheel(&mut m, 42, 100 + 1600), Decision::SteerAndInject { .. }));
    // During host drag: rejected. During remote drag: rejected too.
    m.host_clicked(7, Button::Left, true, 2000);
    assert!(matches!(wheel(&mut m, 7, 2010), Decision::Reject(_)));
    m.host_clicked(7, Button::Left, false, 2020);
    click(&mut m, g, 42, 2030);
    assert!(matches!(wheel(&mut m, 42, 2040), Decision::Reject(_)));
    release(&mut m, g, 2050);
}

#[test]
fn wheel_in_game_mode_no_steer_and_exclusive() {
    let mut m = mux();
    let g = m.generation();
    m.enter_game_mode(SeatId::Remote);
    assert_eq!(
        m.remote_event(g, RemoteEvent::Wheel { delta_y: 120, delta_x: 0, pos: Point::default() }, None, 0),
        Decision::InjectWheel
    );
    m.enter_game_mode(SeatId::Host);
    assert!(matches!(
        m.remote_event(g, RemoteEvent::Wheel { delta_y: 120, delta_x: 0, pos: Point::default() }, None, 10),
        Decision::Reject(_)
    ));
}

#[test]
fn remote_click_and_key_defer_under_host_lease_and_drag() {
    let mut m = mux();
    let g = m.generation();
    m.set_foreground(Some(42));
    m.host_typed(100);
    assert!(matches!(click(&mut m, g, 42, 200), Decision::Defer(_)));
    // Click on another window still works.
    click(&mut m, g, 7, 300);
    release(&mut m, g, 310);
    // Key down defers while host drags; key up always delivered.
    m.host_clicked(9, Button::Left, true, 400);
    let down = RemoteEvent::Key(KeyEvent { vk: 0x41, scan: 0, down: true, extended: false });
    assert!(matches!(m.remote_event(g, down, None, 410), Decision::Defer(_)));
    let up = RemoteEvent::Key(KeyEvent { vk: 0x41, scan: 0, down: false, extended: false });
    assert_eq!(m.remote_event(g, up, None, 420), Decision::InjectKey);
}
