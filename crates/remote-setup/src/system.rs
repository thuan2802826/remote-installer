use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const RD_EXE: &str = r"C:\Program Files\RustDesk\rustdesk.exe";

fn run(cmd: &str, args: &[&str]) -> std::io::Result<Output> {
    Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
}

fn run_ok(cmd: &str, args: &[&str]) -> bool {
    run(cmd, args).map(|o| o.status.success()).unwrap_or(false)
}

fn service_exists(name: &str) -> bool {
    run_ok(r"C:\Windows\System32\sc.exe", &["query", name])
}

fn service_running(name: &str) -> bool {
    run(r"C:\Windows\System32\sc.exe", &["query", name])
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("RUNNING"))
        .unwrap_or(false)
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

pub fn install_rustdesk(bundled: &Path) -> Result<(), String> {
    if !Path::new(RD_EXE).exists() {
        let src = bundled
            .to_str()
            .ok_or_else(|| "invalid bundled RustDesk path".to_string())?;
        run(src, &["--silent-install"]).map_err(|e| e.to_string())?;
        if !wait_for(Duration::from_secs(60), || Path::new(RD_EXE).exists()) {
            return Err("RustDesk installation timed out".into());
        }
    }

    if !service_exists("RustDesk") {
        run(RD_EXE, &["--install-service"]).map_err(|e| e.to_string())?;
        if !wait_for(Duration::from_secs(30), || service_exists("RustDesk")) {
            return Err("RustDesk service was not installed".into());
        }
    }

    if !run_ok(r"C:\Windows\System32\sc.exe", &["config", "RustDesk", "start=", "auto"]) {
        return Err("failed to configure RustDesk service".into());
    }

    if !service_running("RustDesk") {
        let _ = run(r"C:\Windows\System32\sc.exe", &["start", "RustDesk"]);
        if !wait_for(Duration::from_secs(30), || service_running("RustDesk")) {
            return Err("RustDesk service failed to start".into());
        }
    }
    Ok(())
}

pub fn restart_service() {
    let _ = run(r"C:\Windows\System32\sc.exe", &["stop", "RustDesk"]);
    thread::sleep(Duration::from_secs(2));
    let _ = run(r"C:\Windows\System32\sc.exe", &["start", "RustDesk"]);
    let _ = wait_for(Duration::from_secs(30), || service_running("RustDesk"));
}

pub fn apply_options(lang: &str) {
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
    for (key, value) in options {
        let _ = run(RD_EXE, &["--option", key, value]);
    }
}

pub fn set_password(pw: &str) -> bool {
    run_ok(RD_EXE, &["--password", pw])
}

fn valid_id(token: &str) -> bool {
    (6..=16).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_alphanumeric())
        && token.bytes().any(|b| b.is_ascii_digit())
}

pub fn get_id() -> Option<String> {
    let output = run(RD_EXE, &["--get-id"]).ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .flat_map(str::split_whitespace)
        .find(|s| valid_id(s))
        .map(str::to_owned)
}

pub fn remove_meshcentral() {
    for name in ["Mesh Agent", "MeshCentral Agent", "MeshAgent"] {
        let _ = run(r"C:\Windows\System32\sc.exe", &["stop", name]);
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
            run(mesh.to_string_lossy().as_ref(), &["-uninstall"]).is_ok()
        } else if uninstall.is_file() {
            run(uninstall.to_string_lossy().as_ref(), &["/S"]).is_ok()
        } else {
            false
        };
        if ran {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

pub fn install_agent(
    agent_src: &Path,
    device_id: &str,
    device_token: &str,
    rustdesk_id: &str,
    dual: bool,
) -> Result<(), String> {
    if !agent_src.is_file() {
        return Err("agent source is missing".into());
    }

    let dir = Path::new(r"C:\ProgramData\Remote");
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let agent = dir.join("remote-agent.exe");
    let device = dir.join("device.json");

    fs::copy(agent_src, &agent).map_err(|e| e.to_string())?;
    let config = json!({
        "deviceId": device_id,
        "deviceToken": device_token,
        "apiBase": "https://remote.serverlab.cv",
        "rustdeskId": rustdesk_id,
        "dualInputExperimental": dual
    });
    fs::write(
        &device,
        serde_json::to_vec(&config).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    let d = dir.to_string_lossy();
    let f = device.to_string_lossy();
    let system = "*S-1-5-18:(OI)(CI)F";
    let admins = "*S-1-5-32-544:(OI)(CI)F";
    if !run_ok(
        r"C:\Windows\System32\icacls.exe",
        &[d.as_ref(), "/inheritance:r", "/grant:r", system, admins],
    ) {
        return Err("failed to secure agent directory".into());
    }
    if !run_ok(
        r"C:\Windows\System32\icacls.exe",
        &[f.as_ref(), "/inheritance:r", "/grant:r", "*S-1-5-18:F", "*S-1-5-32-544:F"],
    ) {
        return Err("failed to secure device configuration".into());
    }

    let tr = r#""C:\ProgramData\Remote\remote-agent.exe" heartbeat"#;
    if !run_ok(
        r"C:\Windows\System32\schtasks.exe",
        &[
            "/Create",
            "/TN",
            "RemoteHeartbeat",
            "/TR",
            tr,
            "/SC",
            "MINUTE",
            "/MO",
            "1",
            "/RU",
            "SYSTEM",
            "/RL",
            "HIGHEST",
            "/F",
        ],
    ) {
        return Err("failed to create heartbeat task".into());
    }
    let _ = run_ok(r"C:\Windows\System32\schtasks.exe", &["/Run", "/TN", "RemoteHeartbeat"]);
    Ok(())
}
