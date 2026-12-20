use crate::i18n::Lang;
use remote_common::{gen_password, post_json, ApiError};
use serde_json::{json, Value};
use std::{env, fs, path::{Path, PathBuf}, thread, time::Duration};

pub const API: &str = "https://remote.serverlab.cv";

/// API base. REMOTE_API_BASE is honoured ONLY for loopback so CI can run
/// the GUI against a mock code-info server; production always uses API.
fn api_base() -> String {
    if let Ok(v) = env::var("REMOTE_API_BASE") {
        let v = v.trim_end_matches('/').to_owned();
        if v.starts_with("http://127.0.0.1:") || v.starts_with("http://localhost:") {
            return v;
        }
    }
    API.to_owned()
}
pub const HOST: &str = "remote.serverlab.cv";
pub const KEY: &str = "pqI2OeRmxa2xYmoOqLHDTeyzyPwAA6nXukibyOL7cV8=";

pub enum Step { Login, Install, Config, Enroll, Task }

pub struct Opts {
    pub payload_dir: PathBuf,
    pub lang: Lang,
    pub remove_mesh: bool,
    pub dual_input: bool,
}

pub enum Fail { Invalid, Network, Server, Limit, Token, Generic(String) }

fn api_fail(e: ApiError, auth: bool) -> Fail {
    match e {
        ApiError::Network => Fail::Network,
        ApiError::Status(401 | 403) if auth => Fail::Invalid,
        ApiError::Status(429) if auth => Fail::Server,
        ApiError::Status(401 | 403 | 410) => Fail::Token,
        ApiError::Status(409) => Fail::Limit,
        ApiError::Status(_) => Fail::Server,
        _ => Fail::Server,
    }
}

fn field(v: &Value, name: &str) -> Result<String, Fail> {
    v.get(name).and_then(Value::as_str).map(str::to_owned).ok_or(Fail::Server)
}

pub fn login(user: &str, pass: &str) -> Result<(String, String), Fail> {
    let v = post_json(
        &format!("{}/api/installer/login", api_base()),
        json!({ "username": user, "password": pass }),
    ).map_err(|e| api_fail(e, true))?;
    Ok((field(&v, "enrollToken")?, field(&v, "username")?))
}

pub struct CodeInfo {
    pub username: String,
    pub device_name: String,
    pub language: String,
}

/// Validate a filename/manual code WITHOUT consuming it, so the GUI can show
/// which account/device it binds to before anything is installed.
pub fn code_info(code: &str) -> Result<CodeInfo, Fail> {
    let v = post_json(
        &format!("{}/api/installer/code-info", api_base()),
        json!({ "code": code }),
    ).map_err(|e| api_fail(e, false))?;
    Ok(CodeInfo {
        username: field(&v, "username")?,
        device_name: v.get("deviceName").and_then(Value::as_str).unwrap_or("").to_owned(),
        language: v.get("language").and_then(Value::as_str).unwrap_or("en").to_owned(),
    })
}

pub fn run(
    token: &str,
    device_name: &str,
    o: &Opts,
    progress: &dyn Fn(Step),
) -> Result<String, Fail> {
    if o.remove_mesh {
        crate::system::remove_meshcentral();
    }

    crate::log("install step: rustdesk");
    progress(Step::Install);
    crate::system::install_rustdesk(&o.payload_dir.join("rustdesk.exe"))
        .map_err(|e| Fail::Generic(e.to_string()))?;

    crate::log("install step: config");
    progress(Step::Config);
    let pw = gen_password();
    crate::system::restart_service();
    write_configs(o.lang);
    crate::system::apply_options(o.lang.code());

    let mut set = false;
    for _ in 0..5 {
        if crate::system::set_password(&pw) {
            set = true;
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }
    if !set {
        return Err(Fail::Generic("unable to set RustDesk password".into()));
    }

    let mut id = None;
    for _ in 0..10 {
        if let Some(v) = crate::system::get_id() {
            if !v.trim().is_empty() {
                id = Some(v);
                break;
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
    let id = id.ok_or_else(|| Fail::Generic("unable to obtain RustDesk ID".into()))?;

    crate::log("install step: enroll");
    progress(Step::Enroll);
    let hostname = env::var("COMPUTERNAME").unwrap_or_default();
    let name = if device_name.trim().is_empty() { hostname.clone() } else { device_name.trim().to_owned() };
    let enrolled = post_json(
        &format!("{}/api/enroll", api_base()),
        json!({
            "enrollToken": token,
            "rustdeskId": id,
            "credential": pw,
            "name": name,
            "hostname": hostname
        }),
    ).map_err(|e| {
        // A 403 may also mean a device limit; without the response body, token wins.
        api_fail(e, false)
    })?;
    let device_id = field(&enrolled, "deviceId")?;
    let device_token = field(&enrolled, "deviceToken")?;

    crate::log("install step: heartbeat task");
    progress(Step::Task);
    crate::system::install_agent(
        &o.payload_dir.join("remote-agent.exe"),
        &device_id,
        &device_token,
        &id,
        o.dual_input,
    ).map_err(|e| Fail::Generic(e.to_string()))?;

    Ok(id)
}

fn write_configs(lang: Lang) {
    let mut dirs = vec![PathBuf::from(
        r"C:\Windows\ServiceProfiles\LocalService\AppData\Roaming\RustDesk\config",
    )];
    if let Ok(appdata) = env::var("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("RustDesk").join("config"));
    }

    let code = lang.code().to_owned();
    let options = [
        ("custom-rendezvous-server", format!("'{HOST}'")),
        ("relay-server", format!("'{HOST}'")),
        ("api-server", "''".into()),
        ("key", format!("'{KEY}'")),
        ("lang", format!("'{code}'")),
        ("approve-mode", "'password'".into()),
        ("verification-method", "'use-permanent-password'".into()),
        ("enable-hwcodec", "'Y'".into()),
        ("enable-directx-capture", "'Y'".into()),
        ("allow-only-conn-window-open", "'N'".into()),
        ("lock-after-session-end", "'N'".into()),
        ("enable-block-input", "'N'".into()),
        ("enable-keyboard", "'Y'".into()),
        ("enable-clipboard", "'Y'".into()),
        ("enable-file-transfer", "'Y'".into()),
        ("direct-server", "'N'".into()),
    ];
    let local = [("lang", format!("'{code}'"))];

    for dir in dirs {
        if fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let _ = merge_toml(
            &dir.join("RustDesk2.toml"),
            "",
            &[("rendezvous_server", format!("'{HOST}:21116'"))],
        );
        let _ = merge_toml(&dir.join("RustDesk2.toml"), "options", &options);
        let _ = merge_toml(&dir.join("RustDesk_local.toml"), "options", &local);
    }
}

fn merge_toml(path: &Path, target: &str, entries: &[(&str, String)]) -> std::io::Result<()> {
    let old = fs::read_to_string(path).unwrap_or_default();
    let mut out = Vec::new();
    let mut section = String::new();
    let mut done = vec![false; entries.len()];

    for line in old.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if section == target {
                append_missing(&mut out, entries, &done);
            }
            section = trimmed[1..trimmed.len() - 1].trim().to_owned();
        }
        if section == target {
            if let Some((key, value)) = entries.iter().enumerate().find_map(|(i, (k, v))| {
                let lhs = trimmed.split_once('=').map(|x| x.0.trim())?;
                (lhs == *k).then_some((i, v))
            }) {
                out.push(format!("{} = {}", entries[key].0, value));
                done[key] = true;
                continue;
            }
        }
        out.push(line.to_owned());
    }
    if section == target {
        append_missing(&mut out, entries, &done);
    } else {
        if !out.is_empty() && !out.last().unwrap().is_empty() {
            out.push(String::new());
        }
        if !target.is_empty() {
            out.push(format!("[{target}]"));
        }
        append_missing(&mut out, entries, &done);
    }
    fs::write(path, out.join("\n") + "\n")
}

fn append_missing(out: &mut Vec<String>, entries: &[(&str, String)], done: &[bool]) {
    for (i, (key, value)) in entries.iter().enumerate() {
        if !done[i] {
            out.push(format!("{key} = {value}"));
        }
    }
}
