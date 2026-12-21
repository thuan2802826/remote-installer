//! Platform-independent core of the own-built Remote service.
//!
//! Target architecture (Chrome Remote Desktop shaped, Thuận's direction
//! 2026-12-21: build our own service, take only a remote core, build our
//! own web client):
//!
//! - `RemoteService` (this crate, SYSTEM): presence/heartbeat, device
//!   binding, signed auto-update check at boot, supervision of the
//!   session-side processes. No GUI, no third-party service.
//! - Session host (user session, next step): screen capture/encode and
//!   input injection — the "remote core" — plus the dual-input agent.
//!   Capture/input cannot live in session 0, so they stay separate
//!   processes the service supervises.
//! - Web client (ours, already live): device cards, one-click session,
//!   panel. No RustDesk GUI/client, no ID/password shown.

use serde::Deserialize;

pub const SERVICE_NAME: &str = "RemoteService";
pub const SERVICE_DISPLAY: &str = "Remote Service (remote.serverlab.cv)";
pub const SERVICE_DESCRIPTION: &str =
    "Remote service for remote.serverlab.cv: presence, device binding and signed auto-update. Installed by Remote Setup; remove via Settings > Apps > Remote.";

/// The subset of `device.json` the service needs. Tokens are used for
/// the heartbeat call only and never logged.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceBinding {
    #[serde(rename = "deviceId")]
    pub device_id: String,
    #[serde(rename = "deviceToken")]
    pub device_token: String,
    #[serde(rename = "apiBase")]
    pub api_base: String,
    #[serde(rename = "dualInput", default)]
    pub dual_input: bool,
}

impl DeviceBinding {
    pub fn parse(json: &[u8]) -> Option<Self> {
        let binding: Self = serde_json::from_slice(json).ok()?;
        if binding.device_id.is_empty()
            || binding.device_token.is_empty()
            || !binding.api_base.starts_with("https://")
        {
            return None;
        }
        Some(binding)
    }

    pub fn heartbeat_url(&self) -> String {
        format!("{}/api/heartbeat", self.api_base.trim_end_matches('/'))
    }
}

/// Restart backoff for supervised children: 1s doubling to a 60s cap,
/// reset after a clean run. Keeps a crashing session host from spinning
/// CPU on a 4GB machine.
pub fn restart_backoff_secs(consecutive_failures: u32) -> u64 {
    match consecutive_failures {
        0 => 0,
        n => (1u64 << n.min(6)).min(60),
    }
}

/// What the service should do about a supervised child this tick.
#[derive(Debug, PartialEq, Eq)]
pub enum SuperviseAction {
    /// Child is running; nothing to do.
    None,
    /// Child is down and backoff has elapsed; start it.
    Start,
    /// Child is down but still backing off; wait this many seconds.
    Wait(u64),
}

pub fn supervise(child_running: bool, consecutive_failures: u32, secs_since_exit: u64) -> SuperviseAction {
    if child_running {
        return SuperviseAction::None;
    }
    let backoff = restart_backoff_secs(consecutive_failures);
    if secs_since_exit >= backoff {
        SuperviseAction::Start
    } else {
        SuperviseAction::Wait(backoff - secs_since_exit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_parse_requires_https_and_tokens() {
        let ok = br#"{"deviceId":"d1","deviceToken":"t1","apiBase":"https://remote.serverlab.cv","dualInput":true}"#;
        let binding = DeviceBinding::parse(ok).unwrap();
        assert_eq!(binding.heartbeat_url(), "https://remote.serverlab.cv/api/heartbeat");
        assert!(binding.dual_input);
        // http, empty token and garbage must never be trusted.
        assert!(DeviceBinding::parse(
            br#"{"deviceId":"d1","deviceToken":"t1","apiBase":"http://x"}"#
        )
        .is_none());
        assert!(DeviceBinding::parse(
            br#"{"deviceId":"d1","deviceToken":"","apiBase":"https://x"}"#
        )
        .is_none());
        assert!(DeviceBinding::parse(b"not json").is_none());
    }

    #[test]
    fn backoff_doubles_and_caps() {
        assert_eq!(restart_backoff_secs(0), 0);
        assert_eq!(restart_backoff_secs(1), 2);
        assert_eq!(restart_backoff_secs(3), 8);
        assert_eq!(restart_backoff_secs(20), 60);
    }

    #[test]
    fn supervise_decisions() {
        assert_eq!(supervise(true, 5, 0), SuperviseAction::None);
        assert_eq!(supervise(false, 0, 0), SuperviseAction::Start);
        assert_eq!(supervise(false, 3, 3), SuperviseAction::Wait(5));
        assert_eq!(supervise(false, 3, 8), SuperviseAction::Start);
    }
}
