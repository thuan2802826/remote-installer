//! Presence WebSocket: one wss connection to /api/host/presence-ws so the
//! dashboard sees the host online in realtime. Auth is the first text
//! frame: {"deviceId","deviceToken","agentVersion"}. Server may push
//! {"type":"update-check"}; HTTP heartbeat remains the fallback and the
//! channel for rotation + update manifests. Ping every 15s, reconnect
//! backoff 1..60s with jitter. Logs connect/disconnect only, no tokens.

use crate::{log_to, Device, VERSION};
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tungstenite::{connect, Message};

fn jitter(max_secs: u64) -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    if max_secs == 0 {
        0
    } else {
        nanos % (max_secs + 1)
    }
}

fn ws_url(api_base: &str) -> String {
    let base = api_base.trim_end_matches('/');
    let ws = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_owned()
    };
    format!("{ws}/api/host/presence-ws")
}

pub fn spawn(
    _base: PathBuf,
    device_path: PathBuf,
    log_path: PathBuf,
    update_requested: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let mut backoff = 1u64;
        loop {
            let device: Option<Device> = fs::read(&device_path)
                .ok()
                .and_then(|d| serde_json::from_slice(&d).ok());
            let Some(device) = device else {
                thread::sleep(Duration::from_secs(30));
                continue;
            };
            let url = ws_url(&device.api_base);
            match connect(&url) {
                Ok((mut socket, _response)) => {
                    // Short read timeout so ping cadence is ours, not the
                    // server's. Works for both plain and rustls streams.
                    match socket.get_mut() {
                        tungstenite::stream::MaybeTlsStream::Plain(s) => {
                            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                        }
                        tungstenite::stream::MaybeTlsStream::Rustls(s) => {
                            let _ = s.get_ref().set_read_timeout(Some(Duration::from_secs(5)));
                        }
                        _ => {}
                    }
                    let auth = json!({
                        "deviceId": device.device_id,
                        "deviceToken": device.device_token,
                        "agentVersion": VERSION
                    });
                    if socket.send(Message::Text(auth.to_string().into())).is_err() {
                        log_to(&log_path, "presence auth send failed");
                    } else {
                        log_to(&log_path, "presence connected");
                        backoff = 1;
                        let mut last_ping = Instant::now();
                        loop {
                            if last_ping.elapsed() >= Duration::from_secs(15) {
                                if socket.send(Message::Ping(Vec::new().into())).is_err() {
                                    break;
                                }
                                last_ping = Instant::now();
                            }
                            match socket.read() {
                                Ok(Message::Text(text)) => {
                                    if let Ok(v) =
                                        serde_json::from_str::<serde_json::Value>(&text)
                                    {
                                        if v.get("type").and_then(|t| t.as_str())
                                            == Some("update-check")
                                        {
                                            log_to(
                                                &log_path,
                                                "presence push: update-check",
                                            );
                                            update_requested
                                                .store(true, Ordering::SeqCst);
                                        }
                                    }
                                }
                                Ok(Message::Ping(data)) => {
                                    let _ = socket.send(Message::Pong(data));
                                }
                                Ok(Message::Close(_)) => break,
                                Ok(_) => {}
                                Err(tungstenite::Error::Io(e))
                                    if e.kind() == std::io::ErrorKind::WouldBlock
                                        || e.kind() == std::io::ErrorKind::TimedOut =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            }
                        }
                        log_to(&log_path, "presence disconnected");
                    }
                }
                Err(_) => {
                    log_to(&log_path, "presence connect failed");
                }
            }
            let wait = backoff + jitter(backoff.min(5));
            thread::sleep(Duration::from_secs(wait));
            backoff = (backoff * 2).min(60);
        }
    });
}
