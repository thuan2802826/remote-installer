//! Remote input host agent (resident, interactive user session).
//!
//! Modes:
//! - `--config <path>`: outbound WS relay to `wss://<apiBase>/api/host/input-ws`
//!   (see TRANSPORT.md). Config `{deviceId,inputToken,apiBase,dualInput,
//!   agentVersion?}`; missing config or `dualInput != true` = dormant,
//!   exit 0 silently. Reconnects with 1s..60s jittered backoff; transport
//!   loss releases all held input immediately and nothing is buffered
//!   across the reconnect.
//! - `--stdin [--permission=control|view]`: legacy JSON-lines IPC for a
//!   trusted local broker (default permission view — fail closed).
//! - `--version`: print version, exit 0. No args: dormant, exit 0.
//!
//! The agent never updates itself: the installer/updater (remote-agent)
//! swaps the exe, guided by `--version` and the `input-active` flag file
//! beside the config (present only while a client is controlling).
//! `{type:"shutdown"}` (WS or stdin) releases everything and exits 0 so
//! the updater can replace the binary cleanly.
//!
//! Idle cost: one blocked socket/stdin read, no hooks/overlay/pad until
//! dual-input is enabled by a controlling client.

use remote_input_mux::agent::{
    auth_message, backoff_delay, handle_msg, load_config, ws_url, AgentConfig, ConfigLoad,
    FlagFile, Outcome, WireSession, MAX_MESSAGE_BYTES,
};
#[cfg(not(windows))]
use remote_input_mux::core::{Decision, RemoteEvent};
use remote_input_mux::gamepad::Rumble;
#[cfg(not(all(windows, feature = "vigem")))]
use remote_input_mux::gamepad::VirtualPad;
#[cfg(not(windows))]
use remote_input_mux::integration::InputBackend;
use remote_input_mux::integration::{probe_host, Permission, SessionController};
use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(not(all(windows, feature = "vigem")))]
struct NoPad;
#[cfg(not(all(windows, feature = "vigem")))]
impl VirtualPad for NoPad {
    fn update(&mut self, _s: remote_input_mux::gamepad::PadState) -> Result<(), String> {
        Err("no virtual pad backend".into())
    }
    fn remove(&mut self) {}
}

#[cfg(not(windows))]
struct NullBackend;
#[cfg(not(windows))]
impl InputBackend for NullBackend {
    fn start_dual(&mut self) -> Result<(), String> {
        Err("host agent E-input chỉ chạy trên Windows".into())
    }
    fn stop_dual(&mut self) {}
    fn handle(&mut self, _ev: RemoteEvent) -> Decision {
        Decision::Reject("not windows")
    }
    fn enter_game(&mut self, _c: remote_input_mux::core::SeatId) {}
    fn exit_game(&mut self) {}
    fn path_switch(&mut self) {}
}

#[cfg(all(windows, feature = "vigem"))]
type Pad = remote_input_mux::gamepad::vigem_backend::VigemPad;
#[cfg(not(all(windows, feature = "vigem")))]
type Pad = NoPad;

#[cfg(windows)]
type Backend = remote_input_mux::integration::WindowsBackend;
#[cfg(not(windows))]
type Backend = NullBackend;

type Ctl = SessionController<Backend, Pad>;

fn make_ctl(permission: Permission) -> Ctl {
    #[cfg(windows)]
    let backend = remote_input_mux::integration::WindowsBackend::new();
    #[cfg(not(windows))]
    let backend = NullBackend;
    SessionController::new(backend, probe_host(consent_present()), permission)
}

fn pad_factory(rumble_tx: &Sender<Rumble>) -> impl FnMut() -> Result<Pad, String> + '_ {
    move || {
        #[cfg(all(windows, feature = "vigem"))]
        {
            remote_input_mux::gamepad::vigem_backend::VigemPad::connect(rumble_tx.clone())
        }
        #[cfg(not(all(windows, feature = "vigem")))]
        {
            let _ = rumble_tx;
            Err::<Pad, String>("ViGEmBus chưa sẵn sàng trên máy đích".into())
        }
    }
}

fn consent_present() -> bool {
    if std::env::var("REMOTE_GAMEPAD_CONSENT").map(|v| v == "1").unwrap_or(false) {
        return true;
    }
    let beside_exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("gamepad-consent.txt")));
    beside_exe.map(|p| p.exists()).unwrap_or(false)
        || Path::new("gamepad-consent.txt").exists()
}

// ------------------------------------------------------------------ logging
// File beside the config (WS mode) or beside the exe (stdin mode).
// NEVER logs the input token, key content, or text commits — only
// lifecycle/transport events. Rotates at ~1 MiB to a single .old file.

struct Logger {
    path: Option<PathBuf>,
}

impl Logger {
    fn new(dir: Option<&Path>) -> Self {
        Self { path: dir.map(|d| d.join("input-agent.log")) }
    }
    fn log(&self, msg: &str) {
        let Some(path) = &self.path else { return };
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() > 1_048_576 {
                let _ = std::fs::rename(path, path.with_extension("log.old"));
            }
        }
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{ts} pid={} {msg}", std::process::id());
        }
    }
}

fn install_panic_hook(logger_path: Option<PathBuf>, flag_path: Option<PathBuf>) {
    std::panic::set_hook(Box::new(move |info| {
        // Best effort on the way down (panic=abort in release): log, drop
        // the active flag so the updater is not blocked forever, and on
        // Windows release held input / restore the host cursor.
        let logger = Logger { path: logger_path.clone() };
        logger.log(&format!("panic: {info}"));
        if let Some(p) = &flag_path {
            let _ = std::fs::remove_file(p);
        }
        #[cfg(windows)]
        remote_input_mux::windows::cleanup();
    }));
}

fn jitter_frac() -> f64 {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    ((n ^ (std::process::id() << 13)) % 1000) as f64 / 1000.0
}

// ------------------------------------------------------------------ stdin

fn run_stdin(permission: Permission, logger: &Logger) -> i32 {
    let mut ctl = make_ctl(permission);
    let mut wire = WireSession::stdin();
    let (rumble_tx, rumble_rx) = channel::<Rumble>();
    let stdout = std::io::stdout();
    let emit = |v: &Value| {
        let mut g = stdout.lock();
        let _ = writeln!(g, "{v}");
        let _ = g.flush();
    };
    emit(&wire.state_value(&ctl));
    logger.log("stdin mode start");

    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    loop {
        // Bounded line read: a runaway broker line cannot OOM the agent.
        let mut line = String::new();
        let read = {
            let mut limited = (&mut reader).take(MAX_MESSAGE_BYTES as u64 + 1);
            limited.read_line(&mut line)
        };
        match read {
            Ok(0) => break, // EOF: broker gone
            Ok(_) => {}
            Err(_) => break,
        }
        while let Ok(r) = rumble_rx.try_recv() {
            emit(&rumble_value(&r));
        }
        if line.len() > MAX_MESSAGE_BYTES {
            // Drain the rest of the oversized line, then report.
            let mut sink = String::new();
            let _ = reader.read_line(&mut sink);
            emit(&json!({"type":"input-error","error":"message_too_large"}));
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            emit(&json!({"type":"input-error","error":"bad_json"}));
            continue;
        };
        let out = handle_msg(&mut ctl, &mut wire, &v, &|| true, &mut pad_factory(&rumble_tx));
        for reply in &out.replies {
            emit(reply);
        }
        if out.shutdown {
            logger.log("shutdown via stdin");
            return 0;
        }
    }
    // stdin closed = broker/session gone: release everything, no lock.
    ctl.disconnect();
    logger.log("stdin closed, released all");
    0
}

fn rumble_value(r: &Rumble) -> Value {
    json!({"type":"gamepad-rumble","index":0,
        "strong": r.large_motor as f64 / 255.0,
        "weak": r.small_motor as f64 / 255.0, "duration": 200})
}

// ------------------------------------------------------------------ WS relay

type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

fn set_read_timeout(ws: &mut Ws, dur: Duration) {
    use tungstenite::stream::MaybeTlsStream;
    match ws.get_mut() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(dur));
            let _ = s.set_nodelay(true);
        }
        MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_mut().set_read_timeout(Some(dur));
            let _ = s.get_mut().set_nodelay(true);
        }
        _ => {}
    }
}

enum SessionEnd {
    /// Transport lost / auth rejected: release-all already done, reconnect.
    Reconnect(String),
    /// Clean exit (shutdown / consent revoked): exit 0.
    Exit,
}

static LAST_SESSION_ARMED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn run_ws(config_path: &Path, first: AgentConfig, logger: &Logger) -> i32 {
    let mut cfg = first;
    let mut flag = FlagFile::new(&cfg.dir);
    flag.clear_stale();
    install_panic_hook(
        Some(cfg.dir.join("input-agent.log")),
        Some(flag.path().to_path_buf()),
    );
    // WS relay only forwards a controlling client (backend authorizes);
    // config/host-ready may still pin permission=view.
    let mut ctl = make_ctl(cfg.permission.unwrap_or(Permission::Control));
    let (rumble_tx, rumble_rx) = channel::<Rumble>();
    let mut attempt: u32 = 0;
    logger.log(&format!("ws mode start version={VERSION} device={}", cfg.device_id));

    loop {
        // Consent + credentials are re-read before every (re)connect:
        // installer flipping dualInput off, or rotating the token, takes
        // effect without killing the process by hand.
        match load_config(config_path) {
            ConfigLoad::Active(fresh) => cfg = *fresh,
            ConfigLoad::Dormant(reason) => {
                ctl.disconnect();
                flag.set_active(false, 0);
                logger.log(&format!("dormant: {reason}"));
                return 0;
            }
        }
        ctl.refresh_caps(probe_host(consent_present()));
        match ws_session(&mut ctl, &cfg, config_path, &mut flag, &rumble_tx, &rumble_rx, logger) {
            SessionEnd::Exit => {
                flag.set_active(false, 0);
                return 0;
            }
            SessionEnd::Reconnect(reason) => {
                // Release-all NOW, drop flag, forget wire generation:
                // nothing buffered may inject after the reconnect.
                ctl.disconnect();
                flag.set_active(false, 0);
                while rumble_rx.try_recv().is_ok() {}
                if LAST_SESSION_ARMED.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    attempt = 0;
                }
                let delay = backoff_delay(attempt, jitter_frac());
                attempt = attempt.saturating_add(1);
                logger.log(&format!(
                    "transport lost ({reason}); released all; reconnect in {delay:?}"
                ));
                std::thread::sleep(delay);
            }
        }
    }
}

fn ws_session(
    ctl: &mut Ctl,
    cfg: &AgentConfig,
    config_path: &Path,
    flag: &mut FlagFile,
    rumble_tx: &Sender<Rumble>,
    rumble_rx: &Receiver<Rumble>,
    logger: &Logger,
) -> SessionEnd {
    let url = ws_url(&cfg.api_base);
    let ws_config = tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (mut ws, _resp) = match tungstenite::client::connect_with_config(&url, Some(ws_config), 0) {
        Ok(pair) => pair,
        Err(e) => return SessionEnd::Reconnect(format!("connect: {e}")),
    };
    set_read_timeout(&mut ws, Duration::from_millis(250));

    // First message is always host-auth with REAL probed capabilities.
    let auth = auth_message(cfg, ctl.capabilities(), VERSION);
    if let Err(e) = ws.send(tungstenite::Message::Text(auth.to_string().into())) {
        return SessionEnd::Reconnect(format!("auth send: {e}"));
    }
    logger.log("connected, host-auth sent");

    let mut wire = WireSession::ws();
    let mut last_rx = Instant::now();
    let mut last_ping = Instant::now();
    let mut last_consent_check = Instant::now();
    let mut last_lock_check = Instant::now();
    let mut was_dual = false;
    let mut last_flag_touch = std::time::Instant::now();

    loop {
        // Drain rumble (game -> client pad) without a writer thread.
        while let Ok(r) = rumble_rx.try_recv() {
            if ws.send(tungstenite::Message::Text(rumble_value(&r).to_string().into())).is_err() {
                return SessionEnd::Reconnect("rumble send failed".into());
            }
        }
        // Keepalive + dead-peer detection.
        if last_ping.elapsed() > Duration::from_secs(30) {
            last_ping = Instant::now();
            if ws.send(tungstenite::Message::Ping(Vec::new().into())).is_err() {
                return SessionEnd::Reconnect("ping failed".into());
            }
        }
        if last_rx.elapsed() > Duration::from_secs(90) {
            return SessionEnd::Reconnect("no traffic for 90s".into());
        }
        // Consent revoked while connected (installer toggle): release + exit.
        if last_consent_check.elapsed() > Duration::from_secs(30) {
            last_consent_check = Instant::now();
            if let ConfigLoad::Dormant(reason) = load_config(config_path) {
                ctl.disconnect();
                flag.set_active(false, 0);
                logger.log(&format!("consent revoked while connected: {reason}"));
                return SessionEnd::Exit;
            }
        }
        // Session locked / secure desktop while controlling: release-all
        // so nothing stays held into the lock screen; dual stays armed
        // only after the client re-enables it post-unlock.
        if ctl.dual_on() && last_lock_check.elapsed() > Duration::from_secs(2) {
            last_lock_check = Instant::now();
            #[cfg(windows)]
            if remote_input_mux::windows::input_desktop_locked() {
                ctl.disconnect();
                flag.set_active(false, 0);
                was_dual = false;
                logger.log("session locked: released all");
                let state = wire.state_value(ctl);
                let _ = ws.send(tungstenite::Message::Text(state.to_string().into()));
            }
        }

        let msg = match ws.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => return SessionEnd::Reconnect(format!("read: {e}")),
        };
        last_rx = Instant::now();
        let text = match msg {
            tungstenite::Message::Text(t) => t.to_string(),
            tungstenite::Message::Ping(p) => {
                let _ = ws.send(tungstenite::Message::Pong(p));
                continue;
            }
            tungstenite::Message::Pong(_) => continue,
            tungstenite::Message::Close(_) => {
                return SessionEnd::Reconnect("relay closed".into());
            }
            _ => continue, // binary/frame: not part of the contract
        };
        if text.len() > MAX_MESSAGE_BYTES {
            return SessionEnd::Reconnect("oversized message".into());
        }
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            let err = json!({"type":"input-error","error":"bad_json"});
            let _ = ws.send(tungstenite::Message::Text(err.to_string().into()));
            continue;
        };

        let consent_path = config_path.to_path_buf();
        let out: Outcome = handle_msg(
            ctl,
            &mut wire,
            &v,
            &move || matches!(load_config(&consent_path), ConfigLoad::Active(_)),
            &mut pad_factory(rumble_tx),
        );
        if out.session_armed {
            LAST_SESSION_ARMED.store(true, std::sync::atomic::Ordering::SeqCst);
            logger.log(&format!("host-ready generation={:?}", wire.generation));
        }
        for reply in &out.replies {
            if ws.send(tungstenite::Message::Text(reply.to_string().into())).is_err() {
                return SessionEnd::Reconnect("reply send failed".into());
            }
        }
        // Keep the flag fresh through long sessions (updater freshness).
        if was_dual && last_flag_touch.elapsed() > std::time::Duration::from_secs(60) {
            flag.touch(wire.generation.unwrap_or(0));
            last_flag_touch = std::time::Instant::now();
        }
        // input-active flag tracks actual control (dual on).
        if ctl.dual_on() != was_dual {
            was_dual = ctl.dual_on();
            flag.set_active(was_dual, wire.generation.unwrap_or(0));
            logger.log(if was_dual {
                "dual-input ON (client controlling)"
            } else {
                "dual-input OFF (released)"
            });
        }
        if out.shutdown {
            ctl.disconnect();
            flag.set_active(false, 0);
            let _ = ws.close(None);
            logger.log("shutdown via relay");
            return SessionEnd::Exit;
        }
        if out.consent_revoked {
            ctl.disconnect();
            flag.set_active(false, 0);
            let _ = ws.close(None);
            logger.log("consent revoked at enable: dormant");
            return SessionEnd::Exit;
        }
    }
}

// ------------------------------------------------------------------ main

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("remote-input-agent {VERSION}");
        return;
    }

    #[cfg(windows)]
    {
        remote_input_mux::windows::set_dpi_awareness();
        // Undo a previous crash's leftovers before anything else: release
        // modifiers, unclip, re-show cursor. (start_dual repeats this.)
        remote_input_mux::windows::restore_after_crash();
    }

    let config_arg = args
        .iter()
        .position(|a| a == "--config")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .or_else(|| args.iter().find_map(|a| a.strip_prefix("--config=").map(str::to_string)));

    if let Some(config_path) = config_arg {
        let config_path = PathBuf::from(config_path);
        let cfg = match load_config(&config_path) {
            ConfigLoad::Active(cfg) => *cfg,
            ConfigLoad::Dormant(_) => return, // exit 0, silent
        };
        // One resident agent per device/session.
        #[cfg(windows)]
        if !remote_input_mux::windows::acquire_single_instance(&format!(
            "RemoteInputAgent-{}",
            cfg.device_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect::<String>()
        )) {
            return; // another instance owns it: exit 0 silently
        }
        #[cfg(not(windows))]
        let _lock = match acquire_lockfile(&cfg.dir) {
            Some(l) => l,
            None => return,
        };
        let logger = Logger::new(Some(&cfg.dir));
        let code = run_ws(&config_path, cfg, &logger);
        // Return (not process::exit) so the single-instance guard drops.
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }

    if args.iter().any(|a| a == "--stdin" || a.starts_with("--permission")) {
        let permission = args
            .iter()
            .find_map(|a| a.strip_prefix("--permission=").map(str::to_string))
            .map(|p| if p == "control" { Permission::Control } else { Permission::View })
            .unwrap_or(Permission::View);
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        let logger = Logger::new(exe_dir.as_deref());
        install_panic_hook(exe_dir.map(|d| d.join("input-agent.log")), None);
        let code = run_stdin(permission, &logger);
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }

    // No config, no broker: dormant.
}

/// Non-Windows single-instance (dev/mock): pid lockfile beside config,
/// stale-pid tolerant. Production single-instance is the named mutex.
#[cfg(not(windows))]
struct LockFile(PathBuf);
#[cfg(not(windows))]
impl Drop for LockFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
#[cfg(not(windows))]
fn acquire_lockfile(dir: &Path) -> Option<LockFile> {
    let path = dir.join("input-agent.lock");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(pid) = raw.trim().parse::<u32>() {
            if Path::new(&format!("/proc/{pid}")).exists() && pid != std::process::id() {
                return None;
            }
        }
    }
    std::fs::write(&path, std::process::id().to_string()).ok()?;
    Some(LockFile(path))
}
