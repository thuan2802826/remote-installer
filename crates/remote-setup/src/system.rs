use remote_common::proc::{run_capture_timeout, run_timeout, run_until};
use serde_json::json;
use std::{
    fs,
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

pub const RD_EXE: &str = r"C:\Program Files\RustDesk\rustdesk.exe";
/// Probe-only fallback location (32-bit install dir). The canonical
/// destination is always `RD_EXE`; this is logged so a stray x86 copy
/// is visible in setup.log instead of silently confusing diagnosis.
pub const RD_EXE_X86: &str = r"C:\Program Files (x86)\RustDesk\rustdesk.exe";
/// Sanity floor for "exe really installed" (a truncated stub from an
/// interrupted install must not count).
const RD_MIN_SIZE: u64 = 1_000_000;
pub const DATA_DIR: &str = r"C:\ProgramData\Remote";

fn log(msg: &str) {
    crate::log(msg);
}

/// Run a child with a hard timeout and log start/outcome. `label` must
/// never contain secrets (passwords/tokens are never logged).
fn run_logged(label: &str, cmd: &str, args: &[&str], timeout: Duration) -> bool {
    log(&format!("sub-step start: {label} (timeout {}s)", timeout.as_secs()));
    match run_timeout(cmd, args, timeout) {
        Ok(out) => {
            log(&format!(
                "sub-step done: {label} timed_out={} exit={:?}",
                out.timed_out,
                out.status.and_then(|s| s.code())
            ));
            out.success()
        }
        Err(e) => {
            log(&format!("sub-step failed: {label} spawn error: {e}"));
            false
        }
    }
}

fn service_exists(name: &str) -> bool {
    remote_common::winapi::service_exists(name)
}

fn service_running(name: &str) -> bool {
    remote_common::winapi::service_running(name)
}

fn wait_for<F: Fn() -> bool>(timeout: Duration, f: F) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if f() {
            return true;
        }
        thread::sleep(Duration::from_secs(1));
    }
    f()
}

fn rd_exe_ready() -> bool {
    remote_common::repair::exe_ready(Path::new(RD_EXE), RD_MIN_SIZE)
}

/// One-line state probe for setup.log: what is actually on disk and in
/// the SCM before/after each repair decision, so the next field failure
/// is diagnosable from the log alone.
fn log_rd_probe(label: &str, bundled: &Path) {
    let exe = remote_common::repair::file_size(Path::new(RD_EXE));
    let x86 = remote_common::repair::file_size(Path::new(RD_EXE_X86));
    let payload = remote_common::repair::file_size(bundled);
    log(&format!(
        "rustdesk probe {label}: exe_exists={} exe_size={exe:?} x86_exe_exists={} x86_exe_size={x86:?} bundled_exists={} bundled_size={payload:?} service_exists={} service_running={}",
        exe.is_some(),
        x86.is_some(),
        payload.is_some(),
        service_exists("RustDesk"),
        service_running("RustDesk"),
    ));
    log_service_diag(label);
}

/// Full SCM registration + status for setup.log. The v1.3.1 field
/// failure ("service failed to start" after two silent 30s waits) was
/// undiagnosable because none of ImagePath/account/exit codes were
/// recorded; now every start decision logs them.
fn log_service_diag(label: &str) {
    let diag = remote_common::winapi::service_diag("RustDesk");
    log(&format!("rustdesk service diag {label}: {}", diag.summary()));
}

/// Stop the service gracefully, then terminate any leftover rustdesk.exe
/// processes (GUI/tray/session server). A user-session RustDesk GUI left
/// open during upgrade (Korea machine screenshot: GUI "Ready" while the
/// installer ran) holds the IPC/single-instance the service process
/// needs, so the freshly started service exits immediately and SCM
/// reports it stopped. The install consent covers closing it; the
/// service respawns its own tray/server after start.
fn stop_rustdesk_processes(reason: &str) {
    if service_running("RustDesk") {
        log(&format!("sub-step: stopping RustDesk service ({reason})"));
        let _ = remote_common::winapi::service_stop("RustDesk");
        let stopped = wait_for(Duration::from_secs(15), || !service_running("RustDesk"));
        log(&format!("sub-step: RustDesk service stopped={stopped}"));
    }
    let pids = remote_common::winapi::process_pids_by_name("rustdesk.exe");
    if !pids.is_empty() {
        log(&format!(
            "sub-step: closing {} leftover rustdesk.exe process(es) ({reason})",
            pids.len()
        ));
        let killed = remote_common::winapi::kill_processes_by_name("rustdesk.exe");
        let gone = wait_for(Duration::from_secs(10), || {
            remote_common::winapi::process_pids_by_name("rustdesk.exe").is_empty()
        });
        log(&format!(
            "sub-step: leftover rustdesk.exe killed={killed} gone={gone}"
        ));
    }
}

/// Poll until Running, logging state/exit-code transitions and bailing
/// early when SCM reports the service stopped with an error instead of
/// burning the full timeout in silence.
fn wait_service_running(timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    let mut last_state = u32::MAX;
    while Instant::now() < end {
        let diag = remote_common::winapi::service_diag("RustDesk");
        if diag.state != last_state {
            log(&format!(
                "sub-step: rustdesk service state={}({}) pid={} win32_exit={} service_exit={}",
                remote_common::repair::service_state_name(diag.state),
                diag.state,
                diag.pid,
                diag.win32_exit_code,
                diag.service_specific_exit_code
            ));
            last_state = diag.state;
        }
        if diag.state == 4 {
            return true;
        }
        if diag.state == 1 && (diag.win32_exit_code != 0 || diag.service_specific_exit_code != 0) {
            // Stopped with a recorded error: it will not come up on its
            // own; let the repair round run now.
            thread::sleep(Duration::from_secs(2));
            if service_running("RustDesk") {
                return true;
            }
            return false;
        }
        thread::sleep(Duration::from_secs(1));
    }
    service_running("RustDesk")
}

fn start_service_once(label: &str) -> bool {
    log_service_diag(label);
    match remote_common::winapi::service_start_detailed("RustDesk") {
        Ok(()) => log(&format!("sub-step: rustdesk service start requested ({label})")),
        Err(e) => log(&format!("sub-step failed: rustdesk service start ({label}): {e}")),
    }
    let running = wait_service_running(Duration::from_secs(30));
    log(&format!(
        "sub-step: rustdesk service running={running} ({label})"
    ));
    if !running {
        log_service_diag(&format!("{label}-failed"));
    }
    running
}

/// Start the RustDesk service, repairing the registration cleanly if it
/// will not come up: close leftover GUI processes, delete the stale
/// service, re-register from the canonical exe, verify ImagePath is
/// exactly `"<RD_EXE>" --service` (rewriting it + LocalSystem account
/// in place if not), then start again. This is a bridge until the
/// own-built Remote service replaces the RustDesk service entirely.
fn start_service_robust() -> Result<(), String> {
    if service_running("RustDesk") {
        log("sub-step skip: rustdesk service start (already running)");
        return Ok(());
    }
    stop_rustdesk_processes("before service start");
    if start_service_once("initial") {
        return Ok(());
    }

    log("sub-step repair: service did not start, re-registering cleanly");
    stop_rustdesk_processes("before service re-register");
    match remote_common::winapi::service_delete("RustDesk") {
        Ok(()) => {
            log("sub-step repair: old RustDesk service registration deleted");
            let gone = wait_for(Duration::from_secs(15), || !service_exists("RustDesk"));
            log(&format!("sub-step repair: service registration gone={gone}"));
        }
        Err(e) => log(&format!(
            "sub-step repair: delete service failed ({e}), will rewrite config in place"
        )),
    }
    if !service_exists("RustDesk") {
        let _ = run_logged(
            "rustdesk --install-service (clean re-register)",
            RD_EXE,
            &["--install-service"],
            Duration::from_secs(60),
        );
        let _ = wait_for(Duration::from_secs(15), || service_exists("RustDesk"));
    }
    if !service_exists("RustDesk") {
        log_service_diag("re-register-failed");
        return Err("RustDesk service could not be re-registered".into());
    }
    // Verify the registration actually points at the canonical exe with
    // --service; rewrite ImagePath/account if it does not.
    let diag = remote_common::winapi::service_diag("RustDesk");
    log(&format!("rustdesk service diag after-re-register: {}", diag.summary()));
    if !remote_common::repair::image_path_matches(&diag.image_path, RD_EXE, "--service") {
        let image_path = format!("\"{RD_EXE}\" --service");
        log(&format!(
            "sub-step repair: rewriting service ImagePath to {image_path} account=LocalSystem"
        ));
        match remote_common::winapi::service_set_image_path(
            "RustDesk",
            &image_path,
            "LocalSystem",
        ) {
            Ok(()) => log("sub-step repair: service ImagePath rewritten"),
            Err(e) => log(&format!("sub-step repair: ImagePath rewrite failed: {e}")),
        }
    }
    if !remote_common::winapi::service_set_auto_start("RustDesk") {
        log("sub-step repair: set auto-start failed");
    }
    stop_rustdesk_processes("before final service start");
    if start_service_once("after-re-register") {
        // The renamed-aside old exe is unlocked now that the GUI that
        // held it is closed; clean it up best-effort.
        let _ = fs::remove_file(format!("{RD_EXE}.remote-old"));
        return Ok(());
    }
    let diag = remote_common::winapi::service_diag("RustDesk");
    Err(format!(
        "RustDesk service failed to start after clean re-register: {}",
        diag.summary()
    ))
}

/// Manual repair: place the bundled RustDesk exe at the canonical path
/// ourselves. Needed when the machine was installed before but the exe
/// is gone/corrupt at `RD_EXE`: `--silent-install` then exits 0 in
/// seconds and produces nothing (it considers RustDesk already
/// installed), so waiting for the exe can only time out. The bundled
/// payload is the complete pinned RustDesk, so copying it in and
/// continuing with --install-service/auto-start/start is a full repair,
/// not a workaround.
fn repair_rustdesk_exe(bundled: &Path, reason: &str) -> Result<(), String> {
    log(&format!(
        "sub-step repair: installing bundled rustdesk.exe manually to {RD_EXE} ({reason})"
    ));
    log_rd_probe("before-repair", bundled);
    if service_running("RustDesk") {
        // Stop first so the destination is not locked by the running
        // service; the copy helper can still rename a locked exe aside
        // if the stop does not complete.
        log("sub-step repair: stopping RustDesk service before replacing exe");
        let _ = remote_common::winapi::service_stop("RustDesk");
        let stopped = wait_for(Duration::from_secs(15), || !service_running("RustDesk"));
        log(&format!(
            "sub-step repair: RustDesk service stopped={stopped}"
        ));
    }
    let outcome =
        remote_common::repair::install_bundled_exe(bundled, Path::new(RD_EXE), RD_MIN_SIZE)?;
    log(&format!(
        "sub-step repair done: rustdesk.exe placed bundled_size={} dest_size={} replaced_existing={} leftover_old={:?}",
        outcome.bundled_size,
        outcome.dest_size,
        outcome.replaced_existing,
        outcome.leftover_old.as_ref().map(|p| p.display().to_string()),
    ));
    log_rd_probe("after-repair", bundled);
    if !rd_exe_ready() {
        return Err("RustDesk repair copy did not produce a usable exe".into());
    }
    Ok(())
}

/// `--install-service` with one repair round: a partial/corrupt exe can
/// make it fail, so re-run the silent install once and, if the service
/// is still missing, place the bundled exe manually before retrying.
fn install_rustdesk_service(
    bundled: &Path,
    progress: &dyn Fn(crate::install::Step),
    // True when the service is already registered but would not start
    // (stale exe path): --install-service must run to completion to
    // rewrite the registration, so the early-success predicate (which
    // is already true) must not kill it immediately.
    reregister: bool,
) -> Result<(), String> {
    progress(crate::install::Step::InstallService);
    for attempt in 1..=2 {
        log(&format!(
            "sub-step start: rustdesk --install-service attempt {attempt} (timeout 60s)"
        ));
        match run_until(
            RD_EXE,
            &["--install-service"],
            Duration::from_secs(60),
            &mut || {
                if reregister {
                    service_running("RustDesk")
                } else {
                    service_exists("RustDesk")
                }
            },
        ) {
            Ok(outcome) => log(&format!(
                "sub-step done: rustdesk --install-service attempt {attempt} timed_out={} early_success={} exit={:?} service_present={}",
                outcome.timed_out,
                outcome.early_success,
                outcome.status.and_then(|s| s.code()),
                service_exists("RustDesk")
            )),
            // A corrupt exe may not even spawn; that is exactly what
            // the repair round below exists for, not a hard failure.
            Err(e) => log(&format!(
                "sub-step failed: rustdesk --install-service attempt {attempt} spawn error: {e}"
            )),
        }
        if service_exists("RustDesk")
            || wait_for(Duration::from_secs(15), || service_exists("RustDesk"))
        {
            return Ok(());
        }
        if attempt == 2 {
            break;
        }
        log("sub-step repair: service still missing, re-running --silent-install once");
        if let Some(src) = bundled.to_str() {
            let _ = run_timeout(src, &["--silent-install"], Duration::from_secs(120));
        }
        if service_exists("RustDesk") {
            return Ok(());
        }
        repair_rustdesk_exe(bundled, "--install-service failed, exe may be corrupt")?;
    }
    Err("RustDesk service was not installed".into())
}

/// Install RustDesk + its service, idempotently: a previous interrupted
/// install (exe present, service missing, or vice versa) resumes from
/// whatever already exists instead of redoing or hanging. Every child
/// process has a hard timeout and null stdio — the v1.2.2 hang was
/// `Command::output()` waiting on pipes inherited by the long-lived
/// RustDesk service/tray children.
///
/// Repair case (v1.3.0 field failure): exe missing at the canonical
/// path on a machine that had RustDesk before. `--silent-install`
/// exits 0 in seconds and installs nothing, so the old code waited
/// 30s and failed with a bogus timeout on every retry. Now that path
/// falls back to placing the bundled exe manually
/// (`repair_rustdesk_exe`) and continues with service install /
/// auto-start / start as usual.
pub fn install_rustdesk(
    bundled: &Path,
    progress: &dyn Fn(crate::install::Step),
) -> Result<(), String> {
    log_rd_probe("initial", bundled);
    // Close any open RustDesk GUI/tray first: it locks the exe being
    // replaced and holds the IPC the service needs to start (v1.3.1
    // field failure: GUI "Ready" open during upgrade, service never
    // reached Running). The service is restarted below.
    stop_rustdesk_processes("installer taking over RustDesk");
    let mut repaired_exe = false;
    if rd_exe_ready() {
        log("sub-step skip: rustdesk silent-install (exe already present, resuming)");
    } else {
        progress(crate::install::Step::InstallSilent);
        let src = bundled
            .to_str()
            .ok_or_else(|| "invalid bundled RustDesk path".to_string())?;
        log("sub-step start: rustdesk --silent-install (timeout 120s)");
        // Success as soon as the installed exe appears (size stable over
        // two polls), even if the installer child has not exited: kill
        // the child, keep its service grandchildren.
        let mut last_size = 0u64;
        let mut stable = 0u32;
        let spawned = run_until(src, &["--silent-install"], Duration::from_secs(120), &mut || {
            let size = fs::metadata(RD_EXE).map(|m| m.len()).unwrap_or(0);
            if size > RD_MIN_SIZE && size == last_size {
                stable += 1;
            } else {
                stable = 0;
                last_size = size;
            }
            stable >= 2
        });
        match spawned {
            Ok(outcome) => log(&format!(
                "sub-step done: rustdesk --silent-install timed_out={} early_success={} exit={:?} exe_present={}",
                outcome.timed_out,
                outcome.early_success,
                outcome.status.and_then(|s| s.code()),
                rd_exe_ready()
            )),
            // Even a spawn failure is repairable by manual copy below;
            // only a missing/too-small bundled payload is fatal there.
            Err(e) => log(&format!(
                "sub-step failed: rustdesk --silent-install spawn error: {e}"
            )),
        }
        // Grace period for a detached installer child still writing
        // the exe after its parent exited, then repair manually
        // instead of reporting a timeout when the bundled exe is
        // perfectly usable.
        if !rd_exe_ready() && !wait_for(Duration::from_secs(30), rd_exe_ready) {
            log_rd_probe("silent-install-produced-no-exe", bundled);
            repair_rustdesk_exe(
                bundled,
                "--silent-install exited without producing the exe",
            )?;
            repaired_exe = true;
        }
    }

    if service_exists("RustDesk") && !repaired_exe {
        log("sub-step skip: rustdesk --install-service (service already present)");
    } else if service_exists("RustDesk") {
        // We just placed the exe manually; rewrite the existing
        // registration from it so the service cannot keep pointing at
        // a stale/missing/x86 path while options/password use RD_EXE.
        log("sub-step repair: re-registering existing service from repaired exe");
        install_rustdesk_service(bundled, progress, true)?;
    } else {
        install_rustdesk_service(bundled, progress, false)?;
    }

    if !remote_common::winapi::service_set_auto_start("RustDesk") {
        return Err("failed to configure RustDesk service auto-start".into());
    }
    log("sub-step done: rustdesk service auto-start configured");

    progress(crate::install::Step::ServiceStart);
    start_service_robust()?;
    log("sub-step done: rustdesk service running");
    log_rd_probe("final", bundled);
    Ok(())
}

/// Final restart AFTER config/options/password are written, so the
/// service registers with our rendezvous server — restarting before
/// writing config (v1.2.2 order) left it on the default rendezvous and
/// the device showed Offline. Waits for Running; logs each phase.
pub fn restart_service() -> bool {
    log("sub-step start: rustdesk service restart (final, after config)");
    stop_rustdesk_processes("final restart after config");
    thread::sleep(Duration::from_secs(1));
    match start_service_robust() {
        Ok(()) => {
            log("sub-step done: rustdesk service restart running=true");
            true
        }
        Err(e) => {
            log(&format!("sub-step failed: rustdesk service restart: {e}"));
            false
        }
    }
}

pub fn apply_options(lang: &str) -> bool {
    let options = [
        ("custom-rendezvous-server", "remote.serverlab.cv"),
        ("relay-server", "remote.serverlab.cv"),
        ("api-server", ""),
        ("key", "pqI2OeRmxa2xYmoOqLHDTeyzyPwAA6nXukibyOL7cV8="),
        ("lang", lang),
        ("approve-mode", "password"),
        ("verification-method", "use-permanent-password"),
        ("enable-hwcodec", "Y"),
        ("lock-after-session-end", "N"),
        ("enable-block-input", "N"),
    ];
    let mut all_ok = true;
    for (key, value) in options {
        // Log the option name only, never values.
        if !run_logged(
            &format!("rustdesk --option {key}"),
            RD_EXE,
            &["--option", key, value],
            Duration::from_secs(15),
        ) {
            all_ok = false;
        }
    }
    all_ok
}

pub fn set_password(pw: &str) -> bool {
    // Label deliberately excludes the password.
    run_logged(
        "rustdesk --password (redacted)",
        RD_EXE,
        &["--password", pw],
        Duration::from_secs(15),
    )
}

fn valid_id(token: &str) -> bool {
    (6..=16).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_alphanumeric())
        && token.bytes().any(|b| b.is_ascii_digit())
}

pub fn get_id() -> Option<String> {
    log("sub-step start: rustdesk --get-id (timeout 15s)");
    let outcome = run_capture_timeout(RD_EXE, &["--get-id"], Duration::from_secs(15)).ok()?;
    log(&format!(
        "sub-step done: rustdesk --get-id timed_out={} exit={:?}",
        outcome.timed_out,
        outcome.status.and_then(|s| s.code())
    ));
    String::from_utf8_lossy(&outcome.stdout)
        .lines()
        .flat_map(str::split_whitespace)
        .find(|s| valid_id(s))
        .map(str::to_owned)
}

/// Outbound reachability of the rendezvous server. A TCP connect to
/// 21116 proves DNS + egress + hbbs listening; it does not by itself
/// prove registration (that is UDP/TCP heartbeat inside RustDesk), so we
/// also log whether the service holds an established connection to the
/// rendezvous/relay ports. Failing the TCP check fails the install
/// loudly instead of a false "Hoàn tất" with an Offline device.
pub fn verify_rendezvous() -> bool {
    log("sub-step start: verify outbound remote.serverlab.cv:21116 (timeout 10s)");
    let addrs: Vec<_> = match ("remote.serverlab.cv", 21116).to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(e) => {
            log(&format!("sub-step failed: verify rendezvous DNS: {e}"));
            return false;
        }
    };
    let mut connected = false;
    for addr in &addrs {
        if TcpStream::connect_timeout(addr, Duration::from_secs(10)).is_ok() {
            connected = true;
            break;
        }
    }
    log(&format!(
        "sub-step done: verify rendezvous tcp21116_connected={connected}"
    ));
    // Give the restarted service a few seconds to register, then log the
    // established-connection signal (informational only, see above).
    for _ in 0..5 {
        if remote_common::winapi::has_established_tcp_to_ports(
            "rustdesk.exe",
            &[21116, 21117, 21118, 21119],
        ) {
            log("sub-step: rustdesk service has established rendezvous/relay connection");
            break;
        }
        thread::sleep(Duration::from_secs(1));
    }
    connected
}

pub fn remove_meshcentral() {
    log("sub-step start: remove MeshCentral agent (if present)");
    for name in ["Mesh Agent", "MeshCentral Agent", "MeshAgent"] {
        let _ = remote_common::winapi::service_stop(name);
    }
    let roots = [
        PathBuf::from(r"C:\Program Files\Mesh Agent"),
        PathBuf::from(r"C:\Program Files (x86)\Mesh Agent"),
        PathBuf::from(r"C:\ProgramData\MeshAgent"),
    ];
    for dir in roots {
        if !dir.is_dir() {
            continue;
        }
        let mesh = dir.join("MeshAgent.exe");
        let uninstall = dir.join("uninstall.exe");
        let ran = if mesh.is_file() {
            run_logged(
                "meshagent -uninstall",
                &mesh.to_string_lossy(),
                &["-uninstall"],
                Duration::from_secs(60),
            )
        } else if uninstall.is_file() {
            run_logged(
                "meshagent uninstall.exe /S",
                &uninstall.to_string_lossy(),
                &["/S"],
                Duration::from_secs(60),
            )
        } else {
            false
        };
        if ran {
            let _ = fs::remove_dir_all(dir);
        }
    }
    log("sub-step done: remove MeshCentral agent");
}

pub struct AgentInstall<'a> {
    pub agent_src: &'a Path,
    pub input_src: &'a Path,
    pub device_id: &'a str,
    pub device_token: &'a str,
    pub input_token: Option<&'a str>,
    pub rustdesk_id: &'a str,
    pub username: &'a str,
    pub api_base: &'a str,
    pub dual: bool,
    /// Reinstall keeping the existing binding: preserve any pending
    /// credential rotation state already in device.json.
    pub reuse_binding: bool,
}

pub fn install_agent(a: &AgentInstall<'_>) -> Result<(), String> {
    if !a.agent_src.is_file() {
        return Err("agent source is missing".into());
    }
    if a.dual && !a.input_src.is_file() {
        return Err("dual input agent source is missing from payload".into());
    }
    if a.dual && a.input_token.map(|t| t.is_empty()).unwrap_or(true) {
        return Err("server did not issue an input token for dual input".into());
    }

    let dir = Path::new(DATA_DIR);
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let agent = dir.join("remote-agent.exe");
    let input_exe = dir.join("remote-input-agent.exe");
    let device = dir.join("device.json");
    let input_cfg = dir.join("input.json");

    // Resident agents lock their exes: stop tasks + processes before
    // overwriting, restart afterwards. This is also the migration path
    // from the old 5-minute one-shot heartbeat task (same task name,
    // definition replaced below).
    log("sub-step start: stop existing Remote agents for upgrade");
    remote_common::winapi::stop_task("RemoteHeartbeat");
    remote_common::winapi::stop_task("RemoteInputAgent");
    let killed_agent = remote_common::winapi::kill_processes_by_name("remote-agent.exe");
    let killed_input = remote_common::winapi::kill_processes_by_name("remote-input-agent.exe");
    log(&format!(
        "sub-step done: stopped agents killed_agent={killed_agent} killed_input={killed_input}"
    ));
    thread::sleep(Duration::from_millis(500));

    fs::copy(a.agent_src, &agent).map_err(|e| format!("copy remote-agent.exe: {e}"))?;

    // Preserve pendingPassword across a binding-reuse reinstall so an
    // in-flight credential rotation is not lost.
    let pending = if a.reuse_binding {
        fs::read(&device)
            .ok()
            .and_then(|d| serde_json::from_slice::<serde_json::Value>(&d).ok())
            .and_then(|v| {
                v.get("pendingPassword")
                    .and_then(|p| p.as_str())
                    .map(str::to_owned)
            })
    } else {
        None
    };
    let mut config = json!({
        "deviceId": a.device_id,
        "deviceToken": a.device_token,
        "apiBase": a.api_base,
        "rustdeskId": a.rustdesk_id,
        "username": a.username,
        "dualInput": a.dual,
        "dualInputExperimental": a.dual
    });
    if let Some(p) = pending {
        config["pendingPassword"] = json!(p);
    }
    fs::write(
        &device,
        serde_json::to_vec(&config).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    // Directory: SYSTEM/Admins full + Users RX (input agent traversal).
    // device.json itself: SYSTEM/Admins only (protected DACL).
    if !remote_common::winapi::acl_agent_dir(&dir.to_string_lossy()) {
        return Err("failed to secure agent directory".into());
    }
    if !remote_common::winapi::restrict_acl(&device.to_string_lossy(), false) {
        return Err("failed to secure device configuration".into());
    }
    // Update staging: SYSTEM/Admins only.
    let staging = dir.join("update");
    let _ = fs::create_dir_all(&staging);
    let _ = remote_common::winapi::restrict_acl(&staging.to_string_lossy(), true);

    if a.dual {
        log("sub-step start: install dual input agent");
        fs::copy(a.input_src, &input_exe)
            .map_err(|e| format!("copy remote-input-agent.exe: {e}"))?;
        let input_config = json!({
            "deviceId": a.device_id,
            "inputToken": a.input_token.unwrap_or_default(),
            "apiBase": a.api_base,
            "dualInput": true
        });
        fs::write(
            &input_cfg,
            serde_json::to_vec(&input_config).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        // Tighten to the console user's SID when determinable; fall back
        // to BUILTIN\Users (logged) rather than failing the install.
        let sid = remote_common::winapi::active_console_user_sid();
        log(&format!(
            "sub-step: input.json ACL principal={}",
            if sid.is_some() { "console-user-sid" } else { "builtin-users-fallback" }
        ));
        if !remote_common::winapi::acl_input_config(&input_cfg.to_string_lossy(), sid.as_deref()) {
            return Err("failed to secure input configuration".into());
        }
        // Pre-create the session flag with user write access (Users
        // cannot create files in the directory). Stale mtime = inactive;
        // a fresh install may defer one update check by <=10min, which
        // is harmless.
        let flag = dir.join("input-active");
        let _ = fs::write(&flag, b"0");
        let _ = remote_common::winapi::acl_user_write(&flag.to_string_lossy(), sid.as_deref());
        remote_common::winapi::create_logon_task_users(
            "RemoteInputAgent",
            r"C:\ProgramData\Remote\remote-input-agent.exe",
            "",
            "ServerLab - remote.serverlab.cv",
            "Remote dual input agent: second mouse and keyboard for remote.serverlab.cv sessions. Runs at logon with least privilege; remove via Settings > Apps > Remote.",
        )
        .map_err(|e| format!("failed to create input agent logon task: {e}"))?;
        // Best effort start now; the logon trigger covers the next logon.
        match remote_common::winapi::run_task("RemoteInputAgent") {
            Ok(()) => log("sub-step done: dual input agent installed and started"),
            Err(e) => log(&format!(
                "sub-step done: dual input agent installed, start deferred to logon ({e})"
            )),
        }
    } else {
        // Not ticked = no dual input: remove task, config and exe, and
        // dualInput:false is already recorded in device.json above.
        log("sub-step start: dual input not selected, removing input agent if present");
        remote_common::winapi::delete_task("RemoteInputAgent");
        let _ = fs::remove_file(&input_cfg);
        let _ = fs::remove_file(&input_exe);
        let _ = fs::remove_file(dir.join("input-active"));
        log("sub-step done: dual input agent absent");
    }

    // Resident heartbeat/presence agent (boot trigger, SYSTEM) replaces
    // the old 5-minute one-shot task of the same name.
    log("sub-step start: create RemoteHeartbeat boot task (resident)");
    remote_common::winapi::create_boot_task(
        "RemoteHeartbeat",
        r"C:\ProgramData\Remote\remote-agent.exe",
        "heartbeat-loop",
        "PT30S",
        "PT0S",
        "ServerLab - remote.serverlab.cv",
        "Remote agent: presence and heartbeat for remote.serverlab.cv, credential rotation and signed auto-update. Installed by Remote Setup; remove via Settings > Apps > Remote.",
    )
    .map_err(|e| format!("failed to create heartbeat task: {e}"))?;
    // Separate boot update check (2 min delay) as a recovery path even
    // if the resident loop is not running.
    remote_common::winapi::create_boot_task(
        "RemoteUpdate",
        r"C:\ProgramData\Remote\remote-agent.exe",
        "update-check",
        "PT2M",
        "PT15M",
        "ServerLab - remote.serverlab.cv",
        "Remote auto-update check at boot for remote.serverlab.cv (signed manifests only). Installed by Remote Setup; remove via Settings > Apps > Remote.",
    )
    .map_err(|e| format!("failed to create update task: {e}"))?;
    let _ = remote_common::winapi::run_task("RemoteHeartbeat");
    log("sub-step done: RemoteHeartbeat + RemoteUpdate tasks created, agent started");
    Ok(())
}
