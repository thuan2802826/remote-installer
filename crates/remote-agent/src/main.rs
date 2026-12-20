use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    env,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    device_id: String,
    device_token: String,
    api_base: String,
    rustdesk_id: String,
    #[serde(default)]
    pending_password: Option<String>,
    #[serde(default)]
    dual_input_experimental: bool,
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    rotate: bool,
    #[serde(default, rename = "newCredential")]
    new_credential: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn log(path: &Path, status: &str) {
    let mut text = fs::read_to_string(path).unwrap_or_default();
    text.push_str(&format!("{} {}\n", now(), status));
    if text.len() > 256 * 1024 {
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(100);
        text = lines[start..].join("\n");
        text.push('\n');
    }
    let _ = fs::write(path, text);
}

fn save(path: &Path, device: &Device) -> bool {
    match serde_json::to_vec(device) {
        Ok(data) => fs::write(path, data).is_ok(),
        Err(_) => false,
    }
}

fn post(agent: &ureq::Agent, url: &str, body: serde_json::Value, log_path: &Path) -> Result<(u16, String), ()> {
    match agent.post(url).send_json(body) {
        Ok(response) => {
            let status = response.status();
            match response.into_string() {
                Ok(body) => Ok((status, body)),
                Err(_) => {
                    log(log_path, "body");
                    Err(())
                }
            }
        }
        Err(ureq::Error::Status(status, _)) => {
            log(log_path, &format!("http{}", status));
            Err(())
        }
        Err(ureq::Error::Transport(_)) => {
            log(log_path, "transport");
            Err(())
        }
    }
}

fn apply_password(password: &str, log_path: &Path) -> bool {
    match Command::new(r"C:\Program Files\RustDesk\rustdesk.exe")
        .arg("--password")
        .arg(password)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => true,
        Ok(_) => {
            log(log_path, "apply");
            false
        }
        Err(_) => {
            log(log_path, "apply");
            false
        }
    }
}

fn confirm(
    agent: &ureq::Agent,
    device: &Device,
    log_path: &Path,
) -> bool {
    // Backend promotes pending_cred_enc when heartbeat carries rotateAck.
    let url = format!("{}/api/heartbeat", device.api_base.trim_end_matches('/'));
    match post(
        agent,
        &url,
        json!({
            "deviceId": device.device_id,
            "deviceToken": device.device_token,
            "rotateAck": true
        }),
        log_path,
    ) {
        Ok((status, _)) if (200..300).contains(&status) => {
            log(log_path, &status.to_string());
            true
        }
        Ok((status, _)) => {
            log(log_path, &format!("http{}", status));
            false
        }
        Err(_) => false,
    }
}

fn cleanup(base: &Path, device_path: &Path, log_path: &Path) {
    remote_common::winapi::delete_task("RemoteHeartbeat");
    let exe = r"C:\Program Files\RustDesk\rustdesk.exe";
    let _ = Command::new(exe)
        .arg("--uninstall-service")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = fs::remove_file(device_path);
    let _ = fs::remove_file(log_path);
    let _ = base;
}

fn main() {
    let exe = match env::current_exe() {
        Ok(path) => path,
        Err(_) => return,
    };
    let base = match exe.parent() {
        Some(path) => path.to_path_buf(),
        None => return,
    };
    let device_path = base.join("device.json");
    let log_path = base.join("heartbeat.log");

    // CI smoke test: create + run + delete a throwaway task through the
    // same Task Scheduler COM path the installer uses. Exit 0 = works.
    if env::args().nth(1).as_deref() == Some("task-selftest") {
        let exe = env::current_exe().unwrap_or_default();
        let ok = remote_common::winapi::create_minute_task(
            "RemoteHeartbeatSelfTest",
            &exe.to_string_lossy(),
            "heartbeat",
            5,
            "ServerLab - remote.serverlab.cv",
            "Remote installer CI self-test task (deleted immediately).",
        )
        .is_ok();
        if ok {
            let _ = remote_common::winapi::run_task("RemoteHeartbeatSelfTest");
            remote_common::winapi::delete_task("RemoteHeartbeatSelfTest");
        }
        std::process::exit(if ok { 0 } else { 1 });
    }

    if env::args().nth(1).as_deref() == Some("cleanup") {
        cleanup(&base, &device_path, &log_path);
        return;
    }

    let mut device: Device = match fs::read(&device_path)
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
    {
        Some(device) => device,
        None => {
            log(&log_path, "missing_device");
            return;
        }
    };

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .build();

    if let Some(password) = device.pending_password.clone() {
        if !apply_password(&password, &log_path) {
            return;
        }
        if confirm(&agent, &device, &log_path) {
            device.pending_password = None;
            if !save(&device_path, &device) {
                log(&log_path, "save");
            }
        }
        return;
    }

    let url = format!("{}/api/heartbeat", device.api_base.trim_end_matches('/'));
    let response = match post(
        &agent,
        &url,
        json!({
            "deviceId": device.device_id,
            "deviceToken": device.device_token
        }),
        &log_path,
    ) {
        Ok(response) => response,
        Err(_) => return,
    };

    if !(200..300).contains(&response.0) {
        log(&log_path, &format!("http{}", response.0));
        return;
    }
    log(&log_path, &response.0.to_string());

    let reply: Reply = match serde_json::from_str(&response.1) {
        Ok(reply) => reply,
        Err(_) => {
            log(&log_path, "json");
            return;
        }
    };

    if !reply.rotate {
        return;
    }
    let Some(password) = reply.new_credential.filter(|p| p.len() >= 4) else {
        log(&log_path, "rotate_no_credential");
        return;
    };
    device.pending_password = Some(password.clone());
    if !save(&device_path, &device) {
        log(&log_path, "save");
        return;
    }
    if !apply_password(&password, &log_path) {
        return;
    }
    if confirm(&agent, &device, &log_path) {
        device.pending_password = None;
        if !save(&device_path, &device) {
            log(&log_path, "save");
        }
    }
}
