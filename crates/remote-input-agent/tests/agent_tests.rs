use remote_input_mux::agent::{
    auth_message, backoff_delay, handle_msg, parse_config, parse_event, ws_url, ConfigLoad,
    FlagFile, WireSession, MAX_MESSAGE_BYTES,
};
use remote_input_mux::core::{Decision, RemoteEvent};
use remote_input_mux::gamepad::{PadState, VirtualPad};
use remote_input_mux::integration::{
    Capabilities, HostProbe, InputBackend, Permission, SessionController,
};
use serde_json::json;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

#[derive(Default)]
struct FakeBackend {
    log: Rc<RefCell<Vec<&'static str>>>,
}
impl InputBackend for FakeBackend {
    fn start_dual(&mut self) -> Result<(), String> { self.log.borrow_mut().push("start"); Ok(()) }
    fn stop_dual(&mut self) { self.log.borrow_mut().push("stop-release"); }
    fn handle(&mut self, _ev: RemoteEvent) -> Decision { Decision::InjectKey }
    fn enter_game(&mut self, _c: remote_input_mux::core::SeatId) {}
    fn exit_game(&mut self) { self.log.borrow_mut().push("game-off-release"); }
    fn path_switch(&mut self) { self.log.borrow_mut().push("path-switch-release"); }
}
struct FakePad;
impl VirtualPad for FakePad {
    fn update(&mut self, _s: PadState) -> Result<(), String> { Ok(()) }
    fn remove(&mut self) {}
}

fn probe_ok() -> HostProbe {
    HostProbe { windows_interactive: true, vigem_compiled: true, gamepad_driver_consented: true }
}
fn ctl() -> (SessionController<FakeBackend, FakePad>, Rc<RefCell<Vec<&'static str>>>) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let backend = FakeBackend { log: log.clone() };
    (SessionController::new(backend, probe_ok(), Permission::Control), log)
}
fn no_pad() -> impl FnMut() -> Result<FakePad, String> {
    || Err("no pad".into())
}

#[test]
fn config_dormant_unless_consented_and_complete() {
    let p = Path::new("/tmp/x/input-config.json");
    assert!(matches!(parse_config("not json", p), ConfigLoad::Dormant(_)));
    assert!(matches!(
        parse_config(r#"{"deviceId":"d","inputToken":"t","dualInput":false}"#, p),
        ConfigLoad::Dormant(_)
    ));
    assert!(matches!(
        parse_config(r#"{"deviceId":"d","dualInput":true}"#, p),
        ConfigLoad::Dormant(_)
    ), "missing token = dormant");
    match parse_config(
        r#"{"deviceId":"d1","inputToken":"sekret","apiBase":"https://remote.serverlab.cv","dualInput":true}"#,
        p,
    ) {
        ConfigLoad::Active(c) => {
            assert_eq!(c.device_id, "d1");
            assert_eq!(c.dir, Path::new("/tmp/x"));
        }
        _ => panic!("expected active"),
    }
}

#[test]
fn ws_url_derivation() {
    assert_eq!(
        ws_url("https://remote.serverlab.cv"),
        "wss://remote.serverlab.cv/api/host/input-ws"
    );
    assert_eq!(ws_url("http://127.0.0.1:9000/"), "ws://127.0.0.1:9000/api/host/input-ws");
    assert_eq!(
        ws_url("wss://remote.serverlab.cv/api/host/input-ws"),
        "wss://remote.serverlab.cv/api/host/input-ws"
    );
}

#[test]
fn auth_message_shape() {
    let p = Path::new("/tmp/x/c.json");
    let cfg = match parse_config(
        r#"{"deviceId":"d1","inputToken":"tok","dualInput":true,"agentVersion":"0.2.0"}"#, p,
    ) {
        ConfigLoad::Active(c) => c,
        _ => panic!(),
    };
    let caps = Capabilities::from_probe(HostProbe::default());
    let m = auth_message(&cfg, &caps, "9.9.9");
    assert_eq!(m["type"], "host-auth");
    assert_eq!(m["deviceId"], "d1");
    assert_eq!(m["inputToken"], "tok");
    assert_eq!(m["agentVersion"], "0.2.0");
    assert_eq!(m["capabilities"]["dualInput"]["supported"], false);
    assert!(m["capabilities"]["dualInput"]["reason"].as_str().unwrap().contains("Windows"));
    assert_eq!(m["capabilities"]["gamepad"]["supported"], false);
}

#[test]
fn backoff_doubles_caps_and_jitters() {
    assert!(backoff_delay(0, 0.5) >= Duration::from_millis(750));
    assert!(backoff_delay(0, 0.5) <= Duration::from_millis(1250));
    assert!(backoff_delay(3, 0.0) >= Duration::from_secs(6));
    assert!(backoff_delay(30, 0.99) <= Duration::from_secs(75));
    assert!(backoff_delay(30, 0.0) >= Duration::from_secs(45));
}

#[test]
fn ws_commands_rejected_before_host_ready_and_stale_generation() {
    let (mut c, _log) = ctl();
    let mut wire = WireSession::ws();
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| true, &mut no_pad());
    assert_eq!(out.replies[0]["error"], "not_ready");
    assert!(!c.dual_on());

    let out = handle_msg(&mut c, &mut wire, &json!({"type":"host-ready","generation":42}),
        &|| true, &mut no_pad());
    assert!(out.session_armed);
    assert_eq!(out.replies[0]["type"], "input-state");
    assert_eq!(out.replies[0]["generation"], 42, "wire generation reported");

    // Stale generation on a control command and on an event: both rejected.
    let out = handle_msg(&mut c, &mut wire,
        &json!({"type":"dual-input","enabled":true,"generation":41}), &|| true, &mut no_pad());
    assert_eq!(out.replies[0]["error"], "stale_generation");
    assert!(!c.dual_on());

    // No generation: host stamps current, command accepted.
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| true, &mut no_pad());
    assert!(c.dual_on());
    assert_eq!(out.replies.last().unwrap()["dualInput"], true);
    assert_eq!(out.replies.last().unwrap()["generation"], 42);

    let out = handle_msg(&mut c, &mut wire,
        &json!({"type":"event","generation":7,"event":{"kind":"move","x":1,"y":2}}),
        &|| true, &mut no_pad());
    assert_eq!(out.replies[0]["error"], "stale_generation");

    // Current generation event: accepted, and NO input-state emitted.
    let out = handle_msg(&mut c, &mut wire,
        &json!({"type":"event","generation":42,"event":{"kind":"move","x":1,"y":2}}),
        &|| true, &mut no_pad());
    assert!(out.replies.is_empty(), "plain event must not emit state: {:?}", out.replies);
}

#[test]
fn state_emitted_only_on_change_capabilities_or_failed_control() {
    let (mut c, _log) = ctl();
    let mut wire = WireSession::stdin();
    // capabilities always answers
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"capabilities"}), &|| true, &mut no_pad());
    assert_eq!(out.replies.len(), 1);
    assert_eq!(out.replies[0]["capabilities"]["dualInput"]["supported"], true);
    // game-mode before dual: error + state (toggle revert)
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"game-mode","enabled":true}),
        &|| true, &mut no_pad());
    assert_eq!(out.replies.len(), 2);
    assert_eq!(out.replies[0]["type"], "input-error");
    assert_eq!(out.replies[1]["type"], "input-state");
    // dual on: state; dual on again (no change): silence
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| true, &mut no_pad());
    assert_eq!(out.replies.len(), 1);
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| true, &mut no_pad());
    assert!(out.replies.is_empty());
    // event error: single message, no state spam
    let out = handle_msg(&mut c, &mut wire,
        &json!({"type":"event","event":{"kind":"bogus"}}), &|| true, &mut no_pad());
    assert_eq!(out.replies.len(), 1);
    assert_eq!(out.replies[0]["error"], "bad_event");
}

#[test]
fn consent_revoked_blocks_enable_and_flags_exit() {
    let (mut c, _log) = ctl();
    let mut wire = WireSession::ws();
    handle_msg(&mut c, &mut wire, &json!({"type":"host-ready","generation":1}),
        &|| true, &mut no_pad());
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| false, &mut no_pad());
    assert!(out.consent_revoked);
    assert!(!c.dual_on());
    assert_eq!(out.replies[0]["error"], "dual_input_not_consented");
}

#[test]
fn permission_revoke_and_disconnect_release_all() {
    let (mut c, log) = ctl();
    let mut wire = WireSession::ws();
    handle_msg(&mut c, &mut wire, &json!({"type":"host-ready","generation":5}),
        &|| true, &mut no_pad());
    handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| true, &mut no_pad());
    assert!(c.dual_on());
    // Relay downgrades to view (revoke): everything released at once.
    handle_msg(&mut c, &mut wire,
        &json!({"type":"host-ready","generation":6,"permission":"view"}), &|| true, &mut no_pad());
    assert!(!c.dual_on());
    assert!(log.borrow().contains(&"stop-release"));
    // And view cannot re-enable.
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| true, &mut no_pad());
    assert_eq!(out.replies[0]["error"], "guest_view_only");
}

#[test]
fn shutdown_releases_and_signals_exit() {
    let (mut c, log) = ctl();
    let mut wire = WireSession::stdin();
    handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| true, &mut no_pad());
    let out = handle_msg(&mut c, &mut wire, &json!({"type":"shutdown"}), &|| true, &mut no_pad());
    assert!(out.shutdown);
    assert!(!c.dual_on());
    assert!(log.borrow().contains(&"stop-release"));
}

#[test]
fn parse_clamps_and_rejects_wrapping_vk() {
    // vk wider than a byte must reject, never truncate 0x10041 -> 'A'.
    assert!(parse_event(&json!({"kind":"key","vk":0x10041,"down":true})).is_none());
    assert!(parse_event(&json!({"kind":"key","vk":0,"down":true})).is_none());
    match parse_event(&json!({"kind":"key","code":"KeyA","scan":999999,"down":true})) {
        Some(RemoteEvent::Key(k)) => {
            assert_eq!(k.vk, 0x41);
            assert_eq!(k.scan, 0xFFFF);
        }
        other => panic!("{other:?}"),
    }
    match parse_event(&json!({"kind":"move","x":999999999,"y":-999999999})) {
        Some(RemoteEvent::Move { pos }) => {
            assert_eq!(pos.x, 65_535);
            assert_eq!(pos.y, -32_768);
        }
        other => panic!("{other:?}"),
    }
    match parse_event(&json!({"kind":"wheel","deltaY":999999,"deltaX":-999999,"x":0,"y":0})) {
        Some(RemoteEvent::Wheel { delta_y, delta_x, .. }) => {
            assert_eq!(delta_y, 12_000);
            assert_eq!(delta_x, -12_000);
        }
        other => panic!("{other:?}"),
    }
    match parse_event(&json!({"kind":"move-relative","dx":50000,"dy":-50000})) {
        Some(RemoteEvent::MoveRelative { dx, dy }) => {
            assert_eq!((dx, dy), (2000, -2000));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn flag_file_lifecycle() {
    let dir = std::env::temp_dir().join(format!("input-agent-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut flag = FlagFile::new(&dir);
    flag.clear_stale();
    assert!(!flag.path().exists());
    flag.set_active(true, 42);
    assert!(flag.path().exists());
    assert!(std::fs::read_to_string(flag.path()).unwrap().contains("generation=42"));
    flag.set_active(false, 0);
    assert!(!flag.path().exists());
    flag.set_active(true, 43);
    drop(flag);
    assert!(!dir.join("input-active").exists(), "drop removes flag");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn message_cap_is_bounded() {
    assert_eq!(MAX_MESSAGE_BYTES, 64 * 1024);
}

#[test]
fn no_buffer_across_reconnect_queue_dropped() {
    let (mut c, _log) = ctl();
    let mut wire = WireSession::ws();
    handle_msg(&mut c, &mut wire, &json!({"type":"host-ready","generation":1}),
        &|| true, &mut no_pad());
    handle_msg(&mut c, &mut wire, &json!({"type":"dual-input","enabled":true}),
        &|| true, &mut no_pad());
    // Queue a key event directly (transport drains per event, but a burst
    // can sit in the controller queue when the socket dies).
    let g = c.generation();
    c.submit(g, RemoteEvent::Key(remote_input_mux::core::KeyEvent {
        vk: 0x41, scan: 0, down: true, extended: false,
    })).unwrap();
    assert_eq!(c.queued(), 1);
    // Transport loss path: disconnect + wire reset.
    c.disconnect();
    wire.reset();
    assert_eq!(c.queued(), 0, "nothing buffered across reconnect");
    assert!(wire.generation.is_none());
    // Old-generation event after reconnect (before new host-ready): rejected.
    let out = handle_msg(&mut c, &mut wire,
        &json!({"type":"event","generation":1,"event":{"kind":"move","x":0,"y":0}}),
        &|| true, &mut no_pad());
    assert_eq!(out.replies[0]["error"], "not_ready");
}
