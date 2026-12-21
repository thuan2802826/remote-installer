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

pub enum Step {
    Login,
    Install,
    InstallSilent,
    InstallService,
    ServiceStart,
    Config,
    Verify,
    Enroll,
    Task,
}

pub struct Opts {
    pub payload_dir: PathBuf,
    pub lang: Lang,
    pub remove_mesh: bool,
    pub dual_input: bool,
}

pub enum Fail { Invalid, Network, Server, Limit, Token, Offline, Generic(String) }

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

/// Best-effort: send the tail of setup.log to the backend after a failed
/// install so support can read it server-side instead of asking the user
/// to screenshot it. Auth is the one-time installer code (or the existing
/// device binding); the log is redacted here and again server-side.
/// Failure to send is logged locally and never masks the original error.
pub fn report_failure(code: Option<&str>, error_kind: &str) {
    let dir = env::var("ProgramData").map(PathBuf::from)
        .unwrap_or_else(|_| env::temp_dir()).join("Remote");
    let raw = fs::read_to_string(dir.join("setup.log")).unwrap_or_default();
    // Last ~32KB: the failing steps are at the end.
    let tail: String = raw.chars().rev().take(32 * 1024).collect::<String>()
        .chars().rev().collect();
    let log = remote_common::redact_log(&tail);
    // Backend accepts only [A-Za-z0-9._+-] (<=64) for errorKind; the
    // generic variant carries a free-text message, keep its slug only.
    let error_kind: String = error_kind.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || "._+-".contains(*c))
        .take(64).collect();
    let binding = existing_binding();
    let body = json!({
        "code": code,
        "deviceId": binding.as_ref().map(|b| b.device_id.clone()),
        "deviceToken": binding.as_ref().map(|b| b.device_token.clone()),
        "version": env!("CARGO_PKG_VERSION"),
        "errorKind": if error_kind.is_empty() { "generic".to_owned() } else { error_kind },
        "log": log,
    });
    match post_json(&format!("{}/api/installer/failure-log", api_base()), body) {
        Ok(_) => crate::log("failure log sent to server for support"),
        Err(e) => crate::log(&format!("failure log send failed ({e}); original error stands")),
    }
}

struct ExistingBinding {
    device_id: String,
    device_token: String,
    rustdesk_id: String,
    username: Option<String>,
    has_input_token: bool,
}

/// A previous install's binding, if device.json is present and parseable.
/// Reinstalling (e.g. to enable dual input, or repairing config/service)
/// must not enroll a duplicate device when the account matches.
fn existing_binding() -> Option<ExistingBinding> {
    let dir = Path::new(crate::system::DATA_DIR);
    let raw = fs::read(dir.join("device.json")).ok()?;
    let v: Value = serde_json::from_slice(&raw).ok()?;
    let device_id = v.get("deviceId")?.as_str()?.to_owned();
    let device_token = v.get("deviceToken")?.as_str()?.to_owned();
    if device_id.is_empty() || device_token.is_empty() {
        return None;
    }
    let has_input_token = fs::read(dir.join("input.json"))
        .ok()
        .and_then(|d| serde_json::from_slice::<Value>(&d).ok())
        .and_then(|v| {
            v.get("inputToken")
                .and_then(|t| t.as_str())
                .map(|t| !t.is_empty())
        })
        .unwrap_or(false);
    Some(ExistingBinding {
        device_id,
        device_token,
        rustdesk_id: v
            .get("rustdeskId")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_owned(),
        username: v
            .get("username")
            .and_then(|x| x.as_str())
            .filter(|x| !x.is_empty())
            .map(str::to_owned),
        has_input_token,
    })
}

pub fn run(
    token: &str,
    device_name: &str,
    username: &str,
    o: &Opts,
    progress: &dyn Fn(Step),
) -> Result<String, Fail> {
    // Decide binding reuse up front: it determines whether we may rotate
    // the RustDesk password (reuse = backend already knows the current
    // credential, do not change it) and whether enroll is skipped.
    let existing = existing_binding();
    let mut reuse: Option<ExistingBinding> = None;
    if let Some(b) = existing {
        let account_matches = match &b.username {
            Some(u) => u.eq_ignore_ascii_case(username),
            // Pre-1.3 device.json has no username: fall back to proving
            // the binding with an authenticated heartbeat probe below.
            None => true,
        };
        if !account_matches {
            crate::log("existing binding: account mismatch, will enroll fresh");
        } else if o.dual_input && !b.has_input_token {
            // Dual input needs an inputToken, which only enroll issues
            // today; reusing would leave dual input without a token.
            crate::log("existing binding: dual input ticked but no input token, will enroll fresh");
        } else {
            // Probe: binding must still be accepted by the backend.
            // A rotate offer in the reply is ignored here — rotation is
            // only promoted on rotateAck, which the agent sends.
            let probe = post_json(
                &format!("{}/api/heartbeat", api_base()),
                json!({
                    "deviceId": b.device_id,
                    "deviceToken": b.device_token,
                    "agentVersion": env!("CARGO_PKG_VERSION")
                }),
            );
            match probe {
                Ok(_) => {
                    crate::log(&format!(
                        "existing binding: heartbeat probe ok, reusing device (username_known={})",
                        b.username.is_some()
                    ));
                    reuse = Some(b);
                }
                Err(e) => {
                    crate::log(&format!(
                        "existing binding: heartbeat probe failed ({e}), will enroll fresh"
                    ));
                }
            }
        }
    }

    if o.remove_mesh {
        crate::log("install step: remove meshcentral");
        crate::system::remove_meshcentral();
    }

    crate::log("install step: rustdesk");
    progress(Step::Install);
    crate::system::install_rustdesk(&o.payload_dir.join("rustdesk.exe"), progress)
        .map_err(Fail::Generic)?;

    crate::log("install step: config");
    progress(Step::Config);
    // Order matters (Offline bug): write config + apply options + set
    // password FIRST, restart the service LAST so it registers with our
    // rendezvous server, then verify outbound reachability.
    write_configs(o.lang);
    crate::log("sub-step done: rustdesk config files written");
    let options_ok = crate::system::apply_options(o.lang.code());
    crate::log(&format!("sub-step done: rustdesk options applied ok={options_ok}"));

    let pw = gen_password();
    if reuse.is_none() {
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
    } else {
        crate::log("sub-step skip: set password (reusing binding, credential unchanged)");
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
    crate::log(&format!("sub-step done: rustdesk id obtained id={id}"));

    // Binding was for a different RustDesk ID (reimaged / ID changed):
    // fall back to a fresh enroll, setting the password we skipped.
    if let Some(b) = &reuse {
        if !b.rustdesk_id.is_empty() && b.rustdesk_id != id {
            crate::log("existing binding: rustdesk id mismatch, will enroll fresh");
            reuse = None;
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
        }
    }

    if !crate::system::restart_service() {
        return Err(Fail::Generic(
            "RustDesk service did not reach Running after final restart".into(),
        ));
    }

    crate::log("install step: verify rendezvous");
    progress(Step::Verify);
    if !crate::system::verify_rendezvous() {
        crate::log("install failed: rendezvous unreachable, device would be Offline");
        return Err(Fail::Offline);
    }

    let (device_id, device_token, input_token) = if let Some(b) = reuse {
        crate::log("install step: enroll skipped (existing binding reused)");
        progress(Step::Enroll);
        // input token (if dual was already on) stays in input.json;
        // install_agent rewrites it from the existing file via reuse path
        // only when dual is ticked, so pass the stored one through.
        let stored_input = if o.dual_input {
            fs::read(Path::new(crate::system::DATA_DIR).join("input.json"))
                .ok()
                .and_then(|d| serde_json::from_slice::<Value>(&d).ok())
                .and_then(|v| {
                    v.get("inputToken")
                        .and_then(|t| t.as_str())
                        .map(str::to_owned)
                })
        } else {
            None
        };
        (b.device_id, b.device_token, stored_input)
    } else {
        crate::log("install step: enroll");
        progress(Step::Enroll);
        let hostname = env::var("COMPUTERNAME").unwrap_or_default();
        let name = if device_name.trim().is_empty() {
            hostname.clone()
        } else {
            device_name.trim().to_owned()
        };
        let enrolled = post_json(
            &format!("{}/api/enroll", api_base()),
            json!({
                "enrollToken": token,
                "rustdeskId": id,
                "credential": pw,
                "name": name,
                "hostname": hostname,
                "dualInput": o.dual_input
            }),
        )
        .map_err(|e| api_fail(e, false))?;
        let device_id = field(&enrolled, "deviceId")?;
        let device_token = field(&enrolled, "deviceToken")?;
        let input_token = enrolled
            .get("inputToken")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        crate::log(&format!(
            "sub-step done: enroll ok input_token_issued={}",
            input_token.is_some()
        ));
        (device_id, device_token, input_token)
    };
    let reuse_binding = existing_binding()
        .map(|b| b.device_id == device_id)
        .unwrap_or(false);

    crate::log("install step: agent tasks");
    progress(Step::Task);
    crate::system::install_agent(&crate::system::AgentInstall {
        agent_src: &o.payload_dir.join("remote-agent.exe"),
        input_src: &o.payload_dir.join("remote-input-agent.exe"),
        device_id: &device_id,
        device_token: &device_token,
        input_token: input_token.as_deref(),
        rustdesk_id: &id,
        username,
        api_base: API,
        dual: o.dual_input,
        reuse_binding,
    })
    .map_err(Fail::Generic)?;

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
