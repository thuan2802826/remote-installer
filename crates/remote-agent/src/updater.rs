//! Signed auto-update. Manifest arrives in the authenticated heartbeat
//! reply: {version, expiresAt, files:[{name,url,sha256,size}], signature}
//! and is Ed25519-verified (compile-in pubkey, canonical bytes in
//! remote_common::update) before any download. Files come only from
//! https://remote.serverlab.cv (redirects refused), land in the
//! SYSTEM/Admins-only staging dir, and must match signed size+SHA-256.
//! Only a strictly newer signed version applies (anti-downgrade).
//! Apply is deferred while a session may be live, health-checked
//! (--version + trial heartbeat), rolled back on failure, and .old
//! copies are kept until a heartbeat from the new version succeeds.
//! device.json / input.json / RustDesk config are never touched and
//! there is no re-enroll. RustDesk itself and the installer are NOT
//! auto-updated (allowlist is the two agent exes only).

use crate::{log_to, now, Ctx, Device, VERSION};
use remote_common::{
    proc::{run_capture_timeout, run_timeout},
    update::{
        is_newer, manifest_expired, update_due, validate_update_file,
        verify_manifest_signature, verify_sha256, ManifestFile,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const CHECK_INTERVAL_SECS: u64 = 6 * 3600;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Deserialize, Clone)]
pub struct Manifest {
    pub version: String,
    #[serde(rename = "expiresAt")]
    pub expires_at: u64,
    pub files: Vec<ManifestEntry>,
    pub signature: String,
}

#[derive(Deserialize, Clone)]
pub struct ManifestEntry {
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct UpdateState {
    #[serde(default)]
    last_check: u64,
    #[serde(default)]
    defer_until: u64,
    /// Version applied but not yet heartbeat-confirmed; .old files are
    /// kept while this is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_verify_version: Option<String>,
}

fn state_path(ctx: &Ctx) -> PathBuf {
    ctx.base.join("update-state.json")
}
fn load_state(ctx: &Ctx) -> UpdateState {
    fs::read(state_path(ctx))
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default()
}
fn save_state(ctx: &Ctx, state: &UpdateState) {
    if let Ok(d) = serde_json::to_vec(state) {
        let _ = fs::write(state_path(ctx), d);
    }
}

pub fn touch_last_check(ctx: &Ctx) {
    let mut state = load_state(ctx);
    state.last_check = now();
    save_state(ctx, &state);
}

/// Called after every successful heartbeat: if we are the pending-verify
/// version, the update is confirmed and rollback copies can go.
pub fn confirm_pending_update(ctx: &Ctx) {
    let mut state = load_state(ctx);
    if let Some(v) = &state.pending_verify_version {
        if v == VERSION {
            for name in ["remote-agent.exe.old", "remote-input-agent.exe.old"] {
                let _ = fs::remove_file(ctx.base.join(name));
            }
            log_to(
                &ctx.update_log_path,
                &format!("update confirmed by heartbeat version={VERSION}, .old removed"),
            );
            state.pending_verify_version = None;
            save_state(ctx, &state);
        }
    }
}

/// A session may be live if the input agent's flag is fresh OR RustDesk
/// holds an established rendezvous/relay connection. The flag alone is
/// user-writable, so it is never trusted in isolation: a stale flag
/// (>10min) with no RustDesk connection does not block forever, and a
/// missing flag does not override a live RustDesk connection.
fn session_may_be_active(ctx: &Ctx) -> bool {
    let flag_fresh = fs::metadata(ctx.base.join("input-active"))
        .and_then(|m| m.modified())
        .map(|t| {
            SystemTime::now()
                .duration_since(t)
                .map(|d| d.as_secs() < 600)
                .unwrap_or(true)
        })
        .unwrap_or(false);
    #[cfg(windows)]
    let rustdesk_connected = remote_common::winapi::has_established_tcp_to_ports(
        "rustdesk.exe",
        &[21116, 21117, 21118, 21119],
    );
    #[cfg(not(windows))]
    let rustdesk_connected = false;
    if flag_fresh || rustdesk_connected {
        log_to(
            &ctx.update_log_path,
            &format!(
                "update deferred: session may be active input_flag_fresh={flag_fresh} rustdesk_connected={rustdesk_connected}"
            ),
        );
        return true;
    }
    false
}

use std::time::SystemTime;

fn validate(ctx: &Ctx, m: &Manifest) -> Result<(), String> {
    if !is_newer(&m.version, VERSION) {
        return Err(format!(
            "version {} not newer than current {VERSION} (downgrade/equal rejected)",
            m.version
        ));
    }
    if manifest_expired(m.expires_at, now()) {
        return Err(format!("manifest expired at {}", m.expires_at));
    }
    if m.files.is_empty() || m.files.len() > 2 {
        return Err("manifest file count out of range".into());
    }
    let mut names: Vec<&str> = m.files.iter().map(|f| f.name.as_str()).collect();
    names.sort();
    names.dedup();
    if names.len() != m.files.len() {
        return Err("duplicate file in manifest".into());
    }
    for f in &m.files {
        if !validate_update_file(&f.name, &f.url) {
            return Err(format!("file not allowlisted or bad url: {}", f.name));
        }
        if f.size == 0 || f.size > MAX_FILE_BYTES {
            return Err(format!("file size out of range: {}", f.name));
        }
        if f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("bad sha256 in manifest: {}", f.name));
        }
    }
    let signed: Vec<ManifestFile<'_>> = m
        .files
        .iter()
        .map(|f| (f.name.as_str(), f.sha256.as_str(), f.size))
        .collect();
    if !verify_manifest_signature(&m.version, m.expires_at, &signed, &m.signature) {
        return Err("Ed25519 signature verification failed".into());
    }
    let _ = ctx;
    Ok(())
}

fn download(ctx: &Ctx, entry: &ManifestEntry, staging: &PathBuf) -> Result<PathBuf, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(120))
        .redirects(0) // cross-host (or any) redirect is refused
        .build();
    let response = agent
        .get(&entry.url)
        .call()
        .map_err(|e| format!("download {}: {e}", entry.name))?;
    if response.status() != 200 {
        return Err(format!(
            "download {}: HTTP {}",
            entry.name,
            response.status()
        ));
    }
    let mut data = Vec::with_capacity(entry.size as usize);
    response
        .into_reader()
        .take(entry.size + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("download {} read: {e}", entry.name))?;
    if data.len() as u64 != entry.size {
        return Err(format!(
            "download {} size mismatch: got {} want {}",
            entry.name,
            data.len(),
            entry.size
        ));
    }
    if !verify_sha256(&data, &entry.sha256) {
        return Err(format!("download {} sha256 mismatch, discarding", entry.name));
    }
    let dest = staging.join(format!("{}.new", entry.name));
    fs::write(&dest, &data).map_err(|e| format!("stage {}: {e}", entry.name))?;
    let _ = ctx;
    Ok(dest)
}

fn version_ok(exe: &PathBuf, want_version: &str) -> bool {
    match run_capture_timeout(
        &exe.to_string_lossy(),
        &["--version"],
        Duration::from_secs(10),
    ) {
        Ok(out) => {
            out.success() && String::from_utf8_lossy(&out.stdout).contains(want_version)
        }
        Err(_) => false,
    }
}

/// Replace one exe: current -> .old, staged -> current. Renaming a
/// running exe is allowed on Windows, which is how the agent updates
/// itself; the old process keeps running from the renamed image until
/// it exits and the new loop takes over.
fn replace_exe(ctx: &Ctx, name: &str, staged: &PathBuf) -> Result<(), String> {
    let current = ctx.base.join(name);
    let old = ctx.base.join(format!("{name}.old"));
    let _ = fs::remove_file(&old);
    if current.exists() {
        fs::rename(&current, &old).map_err(|e| format!("rename {name} to .old: {e}"))?;
    }
    match fs::rename(staged, &current) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Cross-volume staging cannot happen (same dir tree), but
            // fall back to copy, and roll back on failure.
            match fs::copy(staged, &current) {
                Ok(_) => Ok(()),
                Err(_) => {
                    let _ = fs::rename(&old, &current);
                    Err(format!("install {name}: {e}"))
                }
            }
        }
    }
}

fn rollback(ctx: &Ctx, names: &[String]) {
    for name in names {
        let current = ctx.base.join(name);
        let old = ctx.base.join(format!("{name}.old"));
        if old.exists() {
            let _ = fs::remove_file(&current);
            let _ = fs::rename(&old, &current);
            log_to(&ctx.update_log_path, &format!("rollback restored {name}"));
        }
    }
}

pub fn maybe_apply(ctx: &Ctx, _device: &Device, manifest: &Manifest, force: bool, in_loop: bool) {
    let _ = in_loop; // used on Windows for loop handover
    let mut state = load_state(ctx);
    if !force {
        if now() < state.defer_until {
            return;
        }
        if !update_due(state.last_check, now(), CHECK_INTERVAL_SECS) {
            return;
        }
    }
    if let Err(reason) = validate(ctx, manifest) {
        log_to(
            &ctx.update_log_path,
            &format!("update rejected version={} reason={reason}", manifest.version),
        );
        state.last_check = now();
        save_state(ctx, &state);
        return;
    }
    if session_may_be_active(ctx) {
        state.defer_until = now() + 300;
        save_state(ctx, &state);
        return;
    }
    state.last_check = now();
    save_state(ctx, &state);
    log_to(
        &ctx.update_log_path,
        &format!(
            "update applying {} -> {} files={}",
            VERSION,
            manifest.version,
            manifest
                .files
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>()
                .join(",")
        ),
    );

    // Stage + verify everything before touching any live exe.
    let staging = ctx.base.join("update");
    if fs::create_dir_all(&staging).is_err() {
        log_to(&ctx.update_log_path, "update failed: cannot create staging dir");
        return;
    }
    #[cfg(windows)]
    {
        let _ = remote_common::winapi::restrict_acl(&staging.to_string_lossy(), true);
    }
    let mut staged: Vec<(ManifestEntry, PathBuf)> = Vec::new();
    for entry in &manifest.files {
        match download(ctx, entry, &staging) {
            Ok(path) => staged.push((entry.clone(), path)),
            Err(e) => {
                log_to(&ctx.update_log_path, &format!("update failed: {e}"));
                for (_, p) in &staged {
                    let _ = fs::remove_file(p);
                }
                return;
            }
        }
    }

    // Stop the input agent before replacing it (logon task restarts it).
    let updates_input = staged.iter().any(|(e, _)| e.name == "remote-input-agent.exe");
    if updates_input {
        #[cfg(windows)]
        {
            remote_common::winapi::stop_task("RemoteInputAgent");
            remote_common::winapi::kill_processes_by_name("remote-input-agent.exe");
        }
        thread::sleep(Duration::from_millis(500));
    }

    let mut applied: Vec<String> = Vec::new();
    for (entry, path) in &staged {
        match replace_exe(ctx, &entry.name, path) {
            Ok(()) => applied.push(entry.name.clone()),
            Err(e) => {
                log_to(&ctx.update_log_path, &format!("update failed: {e}"));
                rollback(ctx, &applied);
                restart_input_agent(ctx, updates_input);
                return;
            }
        }
    }

    // Health check 1: every new exe reports the new version.
    for name in &applied {
        if !version_ok(&ctx.base.join(name), &manifest.version) {
            log_to(
                &ctx.update_log_path,
                &format!("update health check failed: {name} --version, rolling back"),
            );
            rollback(ctx, &applied);
            restart_input_agent(ctx, updates_input);
            return;
        }
    }

    // Health check 2: trial heartbeat from the NEW agent binary.
    // Exit 2 = transport (network down at boot): keep the new version
    // and keep .old until a real heartbeat confirms. Other failure:
    // roll back.
    if applied.iter().any(|n| n == "remote-agent.exe") {
        let new_agent = ctx.base.join("remote-agent.exe");
        let trial = run_timeout(
            &new_agent.to_string_lossy(),
            &["heartbeat", "--trial"],
            Duration::from_secs(60),
        );
        let code = trial
            .as_ref()
            .ok()
            .and_then(|o| o.status)
            .and_then(|s| s.code());
        match code {
            Some(0) => {
                log_to(
                    &ctx.update_log_path,
                    &format!("update trial heartbeat ok version={}", manifest.version),
                );
            }
            Some(2) => {
                log_to(
                    &ctx.update_log_path,
                    "update trial heartbeat transport failure; keeping new version and .old until heartbeat confirms",
                );
            }
            other => {
                log_to(
                    &ctx.update_log_path,
                    &format!(
                        "update trial heartbeat failed exit={other:?}, rolling back"
                    ),
                );
                rollback(ctx, &applied);
                restart_input_agent(ctx, updates_input);
                return;
            }
        }
    }

    // Keep .old until a heartbeat from the new version succeeds
    // (confirm_pending_update). If the trial already succeeded, the
    // new loop's first heartbeat clears them.
    state.pending_verify_version = Some(manifest.version.clone());
    save_state(ctx, &state);
    log_to(
        &ctx.update_log_path,
        &format!(
            "update applied {} -> {} (pending heartbeat confirmation)",
            VERSION, manifest.version
        ),
    );
    restart_input_agent(ctx, updates_input);

    // Hand over to the new agent loop, then exit so the mutex frees.
    // The new loop retries the mutex while we exit. If spawning fails,
    // the boot task / restart-on-failure brings it back.
    if applied.iter().any(|n| n == "remote-agent.exe") {
        // If a resident loop (old version) is already running and we are
        // not it, it will notice pending_verify and hand over itself.
        #[cfg(windows)]
        if !in_loop
            && !remote_common::winapi::acquire_single_instance_mutex(
                r"Global\RemoteAgentHeartbeatLoop",
            )
        {
            log_to(
                &ctx.update_log_path,
                "resident loop running; it will hand over to the new version",
            );
            return;
        }
        let new_agent = ctx.base.join("remote-agent.exe");
        let spawned = Command::new(&new_agent)
            .arg("heartbeat-loop")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(_) => {
                log_to(&ctx.update_log_path, "new agent loop spawned, old exiting");
                std::process::exit(0);
            }
            Err(e) => {
                log_to(
                    &ctx.update_log_path,
                    &format!("spawn new agent loop failed: {e}; exiting for task restart"),
                );
                std::process::exit(1);
            }
        }
    }
}

fn restart_input_agent(ctx: &Ctx, was_updated: bool) {
    if !was_updated {
        return;
    }
    #[cfg(windows)]
    {
        if remote_common::winapi::task_exists("RemoteInputAgent") {
            match remote_common::winapi::run_task("RemoteInputAgent") {
                Ok(()) => log_to(&ctx.update_log_path, "input agent restarted"),
                Err(e) => log_to(
                    &ctx.update_log_path,
                    &format!("input agent restart deferred to logon: {e}"),
                ),
            }
        }
    }
    #[cfg(not(windows))]
    let _ = ctx;
}

/// A newer version was applied (by the update-check task) while this
/// older loop is running: returns that version so the loop can hand over.
pub fn newer_applied_pending(ctx: &Ctx) -> Option<String> {
    let state = load_state(ctx);
    match state.pending_verify_version {
        Some(v) if v != VERSION && is_newer(&v, VERSION) => Some(v),
        _ => None,
    }
}
