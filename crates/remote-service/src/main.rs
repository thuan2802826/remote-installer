//! RemoteService — our own Windows service (see core.rs for the target
//! architecture). Step 1: a real SCM service that owns presence
//! heartbeat, boot auto-update check and agent supervision, replacing
//! the scheduled-task arrangement and, eventually, the third-party
//! remote service. The capture/encode/input session host is the next
//! step; until it lands the installer keeps the existing bridge.
//!
//! CLI: install | uninstall | start | stop | status | selftest | run
//! (`run` is the SCM entry point; no args = `run` under SCM, status
//! print in a console).

mod core;

use core::{DeviceBinding, SERVICE_DESCRIPTION, SERVICE_DISPLAY, SERVICE_NAME};
use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn data_dir() -> PathBuf {
    env::var("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|_| env::temp_dir())
        .join("Remote")
}

fn log(msg: &str) {
    let dir = data_dir();
    if fs::create_dir_all(&dir).is_ok() {
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("service.log"))
        {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(f, "[{secs}] {msg}");
        }
    }
}

fn load_binding() -> Option<DeviceBinding> {
    let raw = fs::read(data_dir().join("device.json")).ok()?;
    DeviceBinding::parse(&raw)
}

/// One presence heartbeat. Returns a log-safe outcome string; the token
/// itself is never logged.
fn heartbeat_once() -> String {
    let Some(binding) = load_binding() else {
        return "no-device-binding".into();
    };
    let body = serde_json::json!({
        "deviceId": binding.device_id,
        "deviceToken": binding.device_token,
        "agentVersion": VERSION,
        "dualInput": binding.dual_input,
    });
    match remote_common::post_json(&binding.heartbeat_url(), body) {
        Ok(_) => "heartbeat_ok".into(),
        Err(e) => format!("heartbeat_failed {e}"),
    }
}

/// Boot auto-update: delegate to the signed-manifest updater already
/// proven in remote-agent (Ed25519 verify, rollback, defer mid-session)
/// until that logic moves into the service itself.
fn boot_update_check() {
    let agent = data_dir().join("remote-agent.exe");
    if agent.is_file() {
        match Command::new(&agent).arg("update-check").spawn() {
            Ok(_) => log("boot update-check spawned"),
            Err(e) => log(&format!("boot update-check spawn failed: {e}")),
        }
    }
}

/// Service worker: heartbeat every 30s (presence WSS stays with the
/// agent loop until it moves here), stop promptly on SCM stop.
fn worker(stop_rx: mpsc::Receiver<()>) {
    log(&format!("RemoteService {VERSION} starting"));
    boot_update_check();
    loop {
        log(&heartbeat_once());
        // Sleep in 1s slices so Stop is honoured within a second.
        for _ in 0..30 {
            if stop_rx.try_recv().is_ok() {
                log("RemoteService stopping");
                return;
            }
            thread::sleep(Duration::from_secs(1));
        }
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsString;
    use windows_service::{
        define_windows_service,
        service::{
            ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl,
            ServiceExitCode, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
            ServiceType,
        },
        service_control_handler::{self, ServiceControlHandlerResult},
        service_dispatcher,
        service_manager::{ServiceManager, ServiceManagerAccess},
    };

    define_windows_service!(ffi_service_main, service_main);

    fn service_main(_args: Vec<OsString>) {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let status_handle = match service_control_handler::register(
            SERVICE_NAME,
            move |control| match control {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    let _ = stop_tx.send(());
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                _ => ServiceControlHandlerResult::NotImplemented,
            },
        ) {
            Ok(h) => h,
            Err(e) => {
                log(&format!("service handler register failed: {e}"));
                return;
            }
        };
        let set_state = |state: ServiceState| {
            let _ = status_handle.set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: state,
                controls_accepted: ServiceControlAccept::STOP
                    | ServiceControlAccept::SHUTDOWN,
                exit_code: ServiceExitCode::Win32(0),
                checkpoint: 0,
                wait_hint: Duration::default(),
                process_id: None,
            });
        };
        set_state(ServiceState::Running);
        worker(stop_rx);
        set_state(ServiceState::Stopped);
    }

    pub fn run() -> i32 {
        match service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
            Ok(()) => 0,
            Err(e) => {
                // Not launched by SCM (console run): show status instead
                // of dying silently.
                eprintln!("RemoteService {VERSION}: not under SCM ({e}); {}", status());
                0
            }
        }
    }

    fn manager(access: ServiceManagerAccess) -> Result<ServiceManager, String> {
        ServiceManager::local_computer(None::<&str>, access)
            .map_err(|e| format!("open SCM: {e}"))
    }

    pub fn install() -> Result<(), String> {
        let exe = env::current_exe().map_err(|e| e.to_string())?;
        let mgr = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
        let info = ServiceInfo {
            name: OsString::from(SERVICE_NAME),
            display_name: OsString::from(SERVICE_DISPLAY),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: exe,
            launch_arguments: vec![OsString::from("run")],
            dependencies: vec![],
            account_name: None, // LocalSystem
            account_password: None,
        };
        let service = mgr
            .create_service(
                &info,
                ServiceAccess::CHANGE_CONFIG | ServiceAccess::START,
            )
            .map_err(|e| format!("create service: {e}"))?;
        service
            .set_description(SERVICE_DESCRIPTION)
            .map_err(|e| format!("set description: {e}"))?;
        Ok(())
    }

    fn open(access: ServiceAccess) -> Result<windows_service::service::Service, String> {
        manager(ServiceManagerAccess::CONNECT)?
            .open_service(SERVICE_NAME, access)
            .map_err(|e| format!("open service: {e}"))
    }

    pub fn uninstall() -> Result<(), String> {
        let _ = stop();
        open(ServiceAccess::DELETE)?
            .delete()
            .map_err(|e| format!("delete service: {e}"))
    }

    pub fn start() -> Result<(), String> {
        open(ServiceAccess::START)?
            .start::<&str>(&[])
            .map_err(|e| format!("start service: {e}"))
    }

    pub fn stop() -> Result<(), String> {
        open(ServiceAccess::STOP)?
            .stop()
            .map(|_| ())
            .map_err(|e| format!("stop service: {e}"))
    }

    pub fn status() -> String {
        match open(ServiceAccess::QUERY_STATUS)
            .and_then(|s| s.query_status().map_err(|e| format!("query: {e}")))
        {
            Ok(status) => format!("{SERVICE_NAME} state={:?}", status.current_state),
            Err(e) => format!("{SERVICE_NAME} not installed ({e})"),
        }
    }

    fn wait_state(want: ServiceState, timeout: Duration) -> bool {
        let end = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < end {
            if let Ok(s) = open(ServiceAccess::QUERY_STATUS) {
                if let Ok(status) = s.query_status() {
                    if status.current_state == want {
                        return true;
                    }
                }
            }
            thread::sleep(Duration::from_millis(500));
        }
        false
    }

    /// CI proof on a real Windows runner: install → start → Running →
    /// stop → delete, leaving nothing behind.
    pub fn selftest() -> i32 {
        let steps: Vec<(&str, Result<(), String>)> = vec![
            ("install", install()),
            ("start", start()),
        ];
        for (name, result) in steps {
            match result {
                Ok(()) => println!("service-selftest {name}: ok"),
                Err(e) => {
                    println!("service-selftest {name}: FAILED {e}");
                    let _ = uninstall();
                    return 1;
                }
            }
        }
        if !wait_state(ServiceState::Running, Duration::from_secs(30)) {
            println!("service-selftest: never reached Running ({})", status());
            let _ = uninstall();
            return 1;
        }
        println!("service-selftest running: ok ({})", status());
        let _ = stop();
        let stopped = wait_state(ServiceState::Stopped, Duration::from_secs(30));
        println!("service-selftest stopped={stopped}");
        match uninstall() {
            Ok(()) => println!("service-selftest uninstall: ok"),
            Err(e) => {
                println!("service-selftest uninstall: FAILED {e}");
                return 1;
            }
        }
        if stopped {
            0
        } else {
            1
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("run");
    #[cfg(windows)]
    {
        let code = match mode {
            "--version" | "version" => {
                println!("remote-service {VERSION}");
                0
            }
            "install" => report(win::install()),
            "uninstall" => report(win::uninstall()),
            "start" => report(win::start()),
            "stop" => report(win::stop()),
            "status" => {
                println!("{}", win::status());
                0
            }
            "selftest" => win::selftest(),
            _ => win::run(),
        };
        std::process::exit(code);
    }
    #[cfg(not(windows))]
    {
        match mode {
            "--version" | "version" => println!("remote-service {VERSION}"),
            "selftest" => println!("service-selftest: windows only"),
            _ => println!("RemoteService {VERSION}: windows service, core tests run anywhere"),
        }
    }
}

#[cfg(windows)]
fn report(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => {
            println!("ok");
            0
        }
        Err(e) => {
            eprintln!("failed: {e}");
            1
        }
    }
}
