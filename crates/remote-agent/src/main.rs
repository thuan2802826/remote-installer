//! Remote agent: resident presence + heartbeat, credential rotation and
//! signed auto-update.
//!
//! Modes:
//! - `heartbeat-loop` (RemoteHeartbeat boot task, SYSTEM): resident.
//!   Presence WebSocket (wss /api/host/presence-ws, ping 15s, reconnect
//!   backoff 1..60s jitter) plus HTTP heartbeat every 30s ±5s jitter
//!   (fallback + credential rotation + update manifest), offline backoff
//!   30->60->120->300s. Traffic ~1-2KB per 30s heartbeat + WS pings.
//!   Single instance via named mutex; IgnoreNew on the task as well.
//! - `heartbeat [--trial]`: one HTTP heartbeat cycle (trial = health
//!   check after an update, exit 0 ok / 2 transport / 3 other failure).
//! - `update-check` (RemoteUpdate boot task, SYSTEM, 2min delay): one
//!   heartbeat forcing update-manifest processing. Also the migration
//!   path: any mode run as SYSTEM (re)creates the boot tasks, so old
//!   5-minute one-shot installs migrate on their first new-agent run.
//! - `cleanup`: uninstall (tasks, input agent, RustDesk service, files).
//! - `--version`: print version (updater health check).
//! - `task-selftest`: CI create/run/delete of the real task definitions.

mod presence;
mod updater;

use remote_common::proc::run_timeout;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    env,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const AUTHOR: &str = "ServerLab - remote.serverlab.cv";

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub device_id: String,
    pub device_token: String,
    pub api_base: String,
    #[serde(default)]
    pub rustdesk_id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_password: Option<String>,
    #[serde(default, alias = "dualInputExperimental")]
    pub dual_input: bool,
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    rotate: bool,
    #[serde(default, rename = "newCredential")]
    new_credential: Option<String>,
    #[serde(default)]
    update: Option<updater::Manifest>,
}

pub struct Ctx {
    pub base: PathBuf,
    pub device_path: PathBuf,
    pub log_path: PathBuf,
    pub update_log_path: PathBuf,
}

impl Ctx {
    fn new() -> Option<Self> {
        let exe = env::current_exe().ok()?;
        let base = exe.parent()?.to_path_buf();
        Some(Self {
            device_path: base.join("device.json"),
            log_path: base.join("heartbeat.log"),
            update_log_path: base.join("update.log"),
            base,
        })
    }
    pub fn load_device(&self) -> Option<Device> {
        fs::read(&self.device_path)
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
    }
    pub fn save_device(&self, device: &Device) -> bool {
        serde_json::to_vec(device)
            .map(|d| fs::write(&self.device_path, d).is_ok())
            .unwrap_or(false)
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Append a timestamped line, keeping the last ~200 lines. Never log
/// tokens, passwords or credentials — statuses and versions only.
pub fn log_to(path: &Path, msg: &str) {
    let mut text = fs::read_to_string(path).unwrap_or_default();
    text.push_str(&format!("{} {}\n", now(), msg));
    if text.len() > 256 * 1024 {
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(200);
        text = lines[start..].join("\n");
        text.push('\n');
    }
    let _ = fs::write(path, text);
}

fn jitter_secs(max: u64) -> u64 {
    // Cheap jitter from the clock; no RNG dependency needed.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    if max == 0 {
        0
    } else {
        nanos % (max + 1)
    }
}

#[derive(Debug, PartialEq)]
pub enum Hb {
    Ok,
    Transport,
    Http(u16),
    BadJson,
    NoDevice,
}

fn post_heartbeat(
    _ctx: &Ctx,
    device: &Device,
    rotate_ack: bool,
) -> Result<Reply, Hb> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .redirects(0)
        .build();
    let url = format!(
        "{}/api/heartbeat",
        device.api_base.trim_end_matches('/')
    );
    let mut body = json!({
        "deviceId": device.device_id,
        "deviceToken": device.device_token,
        "agentVersion": VERSION,
        "dualInput": device.dual_input
    });
    if rotate_ack {
        body["rotateAck"] = json!(true);
    }
    match agent.post(&url).send_json(body) {
        Ok(response) => {
            let status = response.status();
            if !(200..300).contains(&status) {
                return Err(Hb::Http(status));
            }
            match response.into_string() {
                Ok(text) => serde_json::from_str(&text).map_err(|_| Hb::BadJson),
                Err(_) => Err(Hb::Transport),
            }
        }
        Err(ureq::Error::Status(status, _)) => Err(Hb::Http(status)),
        Err(ureq::Error::Transport(_)) => Err(Hb::Transport),
    }
}

fn apply_password(ctx: &Ctx, password: &str) -> bool {
    // Hard 15s timeout, null stdio: never hang on RustDesk children.
    match run_timeout(
        r"C:\Program Files\RustDesk\rustdesk.exe",
        &["--password", password],
        Duration::from_secs(15),
    ) {
        Ok(out) if out.success() => true,
        _ => {
            log_to(&ctx.log_path, "apply_password_failed");
            false
        }
    }
}

/// One heartbeat cycle: pending-rotation completion, heartbeat,
/// rotation offer handling, update manifest processing (throttled
/// unless `force_update`), and .old cleanup once a post-update
/// heartbeat has succeeded.
pub fn heartbeat_once(ctx: &Ctx, force_update: bool, in_loop: bool, allow_update: bool) -> Hb {
    let Some(mut device) = ctx.load_device() else {
        log_to(&ctx.log_path, "missing_device");
        return Hb::NoDevice;
    };

    // Complete a rotation interrupted by a previous crash/reboot.
    if let Some(password) = device.pending_password.clone() {
        if apply_password(ctx, &password) {
            match post_heartbeat(ctx, &device, true) {
                Ok(_) => {
                    device.pending_password = None;
                    if !ctx.save_device(&device) {
                        log_to(&ctx.log_path, "save_failed");
                    }
                    log_to(&ctx.log_path, "rotate_ack_ok");
                }
                Err(e) => return e,
            }
        } else {
            return Hb::Transport;
        }
    }

    let reply = match post_heartbeat(ctx, &device, false) {
        Ok(r) => r,
        Err(e) => {
            log_to(&ctx.log_path, &format!("heartbeat_failed {e:?}"));
            return e;
        }
    };
    log_to(&ctx.log_path, "heartbeat_ok");

    // A successful heartbeat from the new version confirms the update:
    // now (and only now) drop the .old rollback copies.
    updater::confirm_pending_update(ctx);

    if reply.rotate {
        if let Some(password) = reply.new_credential.filter(|p| p.len() >= 4) {
            device.pending_password = Some(password.clone());
            if ctx.save_device(&device) && apply_password(ctx, &password) {
                match post_heartbeat(ctx, &device, true) {
                    Ok(_) => {
                        device.pending_password = None;
                        let _ = ctx.save_device(&device);
                        log_to(&ctx.log_path, "rotate_ok");
                    }
                    Err(e) => log_to(&ctx.log_path, &format!("rotate_ack_failed {e:?}")),
                }
            }
        } else {
            log_to(&ctx.log_path, "rotate_no_credential");
        }
    }

    if let Some(manifest) = reply.update {
        if allow_update {
            updater::maybe_apply(ctx, &device, &manifest, force_update, in_loop);
        }
    } else if force_update && allow_update {
        log_to(&ctx.update_log_path, "update_check: no update offered");
        updater::touch_last_check(ctx);
    }
    Hb::Ok
}

/// (Re)create the boot tasks. Idempotent; this migrates old one-shot
/// installs and repairs deleted tasks. Fails quietly when not SYSTEM.
pub fn ensure_tasks(ctx: &Ctx) {
    #[cfg(windows)]
    {
        let exe = ctx.base.join("remote-agent.exe");
        let exe = exe.to_string_lossy();
        let hb = remote_common::winapi::create_boot_task(
            "RemoteHeartbeat",
            &exe,
            "heartbeat-loop",
            "PT30S",
            "PT0S",
            AUTHOR,
            "Remote agent: presence and heartbeat for remote.serverlab.cv, credential rotation and signed auto-update. Installed by Remote Setup; remove via Settings > Apps > Remote.",
        );
        let upd = remote_common::winapi::create_boot_task(
            "RemoteUpdate",
            &exe,
            "update-check",
            "PT2M",
            "PT15M",
            AUTHOR,
            "Remote auto-update check at boot for remote.serverlab.cv (signed manifests only). Installed by Remote Setup; remove via Settings > Apps > Remote.",
        );
        if hb.is_err() || upd.is_err() {
            log_to(&ctx.log_path, "ensure_tasks_failed (not SYSTEM?)");
        }
    }
    #[cfg(not(windows))]
    let _ = ctx;
}

fn heartbeat_loop(ctx: Ctx) {
    // Single instance: mutex, retrying briefly while a previous instance
    // (pre-update) exits. The task's IgnoreNew is the second guard.
    #[cfg(windows)]
    {
        let mut acquired = false;
        for _ in 0..60 {
            if remote_common::winapi::acquire_single_instance_mutex(
                r"Global\RemoteAgentHeartbeatLoop",
            ) {
                acquired = true;
                break;
            }
            thread::sleep(Duration::from_millis(500));
        }
        if !acquired {
            log_to(&ctx.log_path, "heartbeat_loop: another instance running, exiting");
            return;
        }
    }
    ensure_tasks(&ctx);
    log_to(&ctx.log_path, &format!("heartbeat_loop start version={VERSION}"));

    let update_requested = Arc::new(AtomicBool::new(false));
    presence::spawn(ctx.base.clone(), ctx.device_path.clone(), ctx.log_path.clone(), update_requested.clone());

    let mut backoff = 30u64;
    let mut first = true;
    loop {
        // Boot: force an update check on the first cycle; afterwards the
        // 6h throttle applies unless presence pushed update-check.
        let force = first || update_requested.swap(false, Ordering::SeqCst);
        first = false;
        let result = heartbeat_once(&ctx, force, true, true);
        // An update applied by the separate RemoteUpdate task while this
        // loop was running: hand over to the new binary and exit.
        if let Some(v) = updater::newer_applied_pending(&ctx) {
            log_to(&ctx.log_path, &format!("newer agent {v} applied, handing over"));
            let _ = std::process::Command::new(ctx.base.join("remote-agent.exe"))
                .arg("heartbeat-loop")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            return;
        }
        match result {
            Hb::Ok => {
                backoff = 30;
                // 30s ±5s jitter, waking early on a pushed update-check.
                let wait = 25 + jitter_secs(10);
                for _ in 0..wait {
                    if update_requested.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            }
            _ => {
                // Offline backoff 30 -> 60 -> 120 -> 300s (cap).
                let wait = backoff + jitter_secs(5);
                log_to(&ctx.log_path, &format!("heartbeat_loop backoff {wait}s"));
                for _ in 0..wait {
                    if update_requested.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
                backoff = (backoff * 2).min(300);
            }
        }
    }
}

/// Start the resident loop detached (mutex makes duplicates harmless).
/// Direct spawn, not run_task: IgnoreNew would swallow a task start
/// while the old one-shot instance of the same task is still running,
/// which is exactly the migration path. Only when enrolled beside us.
fn spawn_loop_if_enrolled(ctx: &Ctx) {
    if !ctx.device_path.exists() {
        return;
    }
    let _ = std::process::Command::new(ctx.base.join("remote-agent.exe"))
        .arg("heartbeat-loop")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn cleanup(ctx: &Ctx) {
    #[cfg(windows)]
    {
        for task in ["RemoteHeartbeat", "RemoteUpdate", "RemoteInputAgent"] {
            remote_common::winapi::stop_task(task);
            remote_common::winapi::delete_task(task);
        }
        // Kill resident/input agents (not ourselves: we run from the
        // install dir during uninstall, they run from ProgramData).
        remote_common::winapi::kill_processes_by_name("remote-input-agent.exe");
        remote_common::winapi::kill_processes_by_name("remote-agent.exe");
    }
    let _ = run_timeout(
        r"C:\Program Files\RustDesk\rustdesk.exe",
        &["--uninstall-service"],
        Duration::from_secs(60),
    );
    for name in [
        "device.json",
        "input.json",
        "input-active",
        "heartbeat.log",
        "update.log",
        "update-state.json",
        "remote-agent.exe.old",
        "remote-input-agent.exe.old",
    ] {
        let _ = fs::remove_file(ctx.base.join(name));
    }
    let _ = fs::remove_dir_all(ctx.base.join("update"));
}

fn task_selftest() -> i32 {
    #[cfg(windows)]
    {
        let exe = env::current_exe().unwrap_or_default();
        let exe = exe.to_string_lossy().into_owned();
        let mut ok = true;
        // Real definitions the installer/agent create, then delete.
        let cases: [(&str, Result<(), String>); 3] = [
            (
                "RemoteHeartbeatSelfTest",
                remote_common::winapi::create_boot_task(
                    "RemoteHeartbeatSelfTest",
                    &exe,
                    "heartbeat",
                    "PT30S",
                    "PT0S",
                    AUTHOR,
                    "Remote installer CI self-test task (deleted immediately).",
                ),
            ),
            (
                "RemoteUpdateSelfTest",
                remote_common::winapi::create_boot_task(
                    "RemoteUpdateSelfTest",
                    &exe,
                    "update-check",
                    "PT2M",
                    "PT15M",
                    AUTHOR,
                    "Remote installer CI self-test task (deleted immediately).",
                ),
            ),
            (
                "RemoteInputAgentSelfTest",
                remote_common::winapi::create_logon_task_users(
                    "RemoteInputAgentSelfTest",
                    &exe,
                    "",
                    AUTHOR,
                    "Remote installer CI self-test task (deleted immediately).",
                ),
            ),
        ];
        for (name, result) in cases {
            match result {
                Ok(()) => {
                    println!("task-selftest {name}: created");
                    remote_common::winapi::delete_task(name);
                    if remote_common::winapi::task_exists(name) {
                        println!("task-selftest {name}: DELETE FAILED");
                        ok = false;
                    }
                }
                Err(e) => {
                    println!("task-selftest {name}: FAILED {e}");
                    ok = false;
                }
            }
        }
        if ok {
            0
        } else {
            1
        }
    }
    #[cfg(not(windows))]
    {
        println!("task-selftest: windows only");
        0
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("heartbeat");
    match mode {
        "--version" | "version" => {
            println!("remote-agent {VERSION}");
        }
        "task-selftest" => std::process::exit(task_selftest()),
        _ => {
            let Some(ctx) = Ctx::new() else { return };
            match mode {
                "heartbeat-loop" => heartbeat_loop(ctx),
                "update-check" => {
                    ensure_tasks(&ctx);
                    spawn_loop_if_enrolled(&ctx);
                    let _ = heartbeat_once(&ctx, true, false, true);
                }
                "cleanup" => cleanup(&ctx),
                _ => {
                    // heartbeat [--trial]; also the old one-shot task's
                    // entry point, so migrate tasks + start the loop.
                    let trial = args.iter().any(|a| a == "--trial");
                    if !trial {
                        ensure_tasks(&ctx);
                        spawn_loop_if_enrolled(&ctx);
                    }
                    let result = heartbeat_once(&ctx, false, false, !trial);
                    if trial {
                        std::process::exit(match result {
                            Hb::Ok => 0,
                            Hb::Transport => 2,
                            _ => 3,
                        });
                    }
                }
            }
        }
    }
}
