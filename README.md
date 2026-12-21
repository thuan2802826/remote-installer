# Remote installer

One-click enrollment installer for the Remote service
(`remote.serverlab.cv`), built on the official, unmodified RustDesk client
(AGPL-3.0, fork: https://github.com/thuan2802826/rustdesk).

Flow: web login -> Add computer (name/note/language) -> Confirm downloads
`Remote-Setup-<code>.exe` (identical template bytes for every account; the
one-time code is in the filename only, see TRAILER.md) -> run on target PC
-> shows the account/device it will join -> installs RustDesk as a service pointed at
our server, generates an internal credential, enrolls, and installs a tiny
Rust heartbeat agent (scheduled task, SYSTEM, every minute; password
rotation + inventory). No ID/password typing on the target. If the token is
missing/expired/used, the GUI falls back to account login.

## Layout (full Rust, NSIS is only the shell)

- `crates/remote-setup` — native Win32 GUI (native-windows-gui, no Flutter/
  Electron): language VI/EN/KO/ZH, filename-code + manual-code fallback, login fallback,
  options (remove old MeshCentral Agent if found; dual mouse+keyboard logon
  agent, default off), install/enroll. Reinstalling over an existing
  `C:\ProgramData\Remote\device.json` whose account matches reuses the
  binding (no duplicate enroll, credential unchanged) and only repairs
  config/service/agent. Every child process runs with null stdio and a
  hard timeout (silent-install 120s, install-service 60s, option/password/
  get-id 15s) and logs sub-steps to `setup.log`; config is written before
  the final service restart and outbound `remote.serverlab.cv:21116` is
  verified before success is reported.
- `crates/remote-agent` — resident agent (RemoteHeartbeat boot task,
  SYSTEM): presence WebSocket (`wss /api/host/presence-ws`, first-frame
  auth `{deviceId,deviceToken,agentVersion}`, ping 15s, reconnect backoff
  1..60s jitter) + HTTP heartbeat every 30s ±5s (fallback, credential
  rotation, update manifest; offline backoff 30->60->120->300s; traffic
  ~1-2KB/30s). Single instance (mutex + task IgnoreNew), restart on
  failure. `update-check` mode (RemoteUpdate boot task, 2min delay) and
  the heartbeat piggyback (6h throttle, plus presence push) apply signed
  auto-updates; `--version`, `heartbeat --trial` and `cleanup` modes for
  the updater/uninstaller.
- `crates/remote-input-agent` — dual-input agent (second mouse/keyboard),
  integrated by the coordinator; see integration point below.
- `crates/remote-common` — filename-code parse/normalize, API client, password generation.
- `crates/remote-pack` — legacy trailer tool, no longer used by the web flow.
- `installer/Remote.nsi` — NSIS MUI2 shell (welcome/license/finish, 4
  languages, admin), extracts payload, runs the Rust GUI, writes uninstaller.
- CI downloads pinned official RustDesk Windows x64, verifies SHA-256 and
  Authenticode signature, builds Rust with LTO/opt-size/strip, compiles NSIS,
  uploads `Remote-Setup.exe` + SHA-256, and tests filename-code parsing,
  version metadata and no-PowerShell on the Windows runner.

Host config: self-hosted rendezvous/relay + public key, permanent-password
only (`verification-method=use-permanent-password`, `approve-mode=password`),
hardware codec on (Quick Sync H264), `lock-after-session-end=N`,
`enable-block-input=N` — disconnecting never locks the screen or sticks input.
Codec preference/FPS/quality are controller/gateway-side (H264, balanced,
30fps default; 60fps adaptive for game mode is a fork item), not host keys.

## Roadmap (fork thuan2802826/rustdesk)

1. Dual input (level 1/2) via `remote-input-agent` (see integration point).
2. Input multiplexer refinements: two independent mice/keyboards, raw input,
   release all keys/buttons on disconnect/focus loss, IME composition stays
   on the host (remote IME never changes host IME). Reference: openMouse
   (Apache-2.0). No MouseMux/proprietary components.
3. Slim host fork: drop Flutter/heavy UI, keep capture/codec/network/input;
   report NAT type / direct-vs-relay truthfully; WebRTC direct path for web.
4. Signed installer (currently unsigned: Windows SmartScreen will warn).

## API contract assumed

- `POST /api/installer/code-info {code} -> {username,deviceName,language,expiresAt}` (no consume)
- `POST /api/installer/login {username,password} -> {enrollToken,username}`
- `POST /api/enroll {enrollToken,rustdeskId,credential,name,hostname,dualInput} -> {deviceId,deviceToken,inputToken?}`
  (`inputToken` required when `dualInput` is true)
- `POST /api/heartbeat {deviceId,deviceToken,agentVersion,dualInput,rotateAck?} -> {rotate?,newCredential?,update?}`
- Presence: `wss /api/host/presence-ws`, first frame
  `{deviceId,deviceToken,agentVersion}`, server may push
  `{"type":"update-check"}`

## Auto-update (signed)

Heartbeat `update` manifest:
`{version, expiresAt, files:[{name,url,sha256,size}], signature}` where
`signature` is base64 Ed25519 over the canonical bytes
`remote-update-v1\n{version}\n{expiresAt}\n` + one
`{name} {sha256} {size}\n` line per file sorted by name, verified against
the compile-in pubkey in `crates/remote-common/src/update.rs` (private key
offline). Only `remote-agent.exe` / `remote-input-agent.exe` may be
replaced (RustDesk and the installer are not auto-updated), only from
`https://remote.serverlab.cv` with redirects refused, only strictly newer
signed versions, staged in the SYSTEM/Admins-only
`C:\ProgramData\Remote\update\`, size+SHA-256 verified, deferred while a
session may be live (fresh `input-active` flag or an established RustDesk
rendezvous/relay TCP connection), health-checked (`--version` + trial
heartbeat), rolled back on failure, `.old` kept until a heartbeat from the
new version succeeds. `device.json`/`input.json`/RustDesk config are never
touched; no re-enroll. Log: `C:\ProgramData\Remote\update.log`.

## Input agent integration point (coordinator)

CI refuses to ship without the dual-input agent. To integrate: copy the
crate to `crates/remote-input-agent`, add it to workspace `members`, use
`version.workspace = true` (single version source, currently 1.3.0), and
support `--version` printing the version (updater health check; CI also
runs it). NSIS already packages `payload\remote-input-agent.exe`; CI
stages it from `target/release/remote-input-agent.exe`. At install time
(dual ticked) the setup GUI copies it to
`C:\ProgramData\Remote\remote-input-agent.exe`, writes
`input.json {deviceId,inputToken,apiBase,dualInput:true}` with a DACL of
SYSTEM/Admins full + read for the console user's SID (BUILTIN\Users
fallback, logged), and creates the `RemoteInputAgent` logon task
(BUILTIN\Users, least privilege, restart on failure). Unticked installs
delete the task, `input.json` and the exe. The input agent should rewrite/touch the pre-created
`C:\ProgramData\Remote\input-active` flag file at least every few
minutes while a dual-input session is live (never delete it: Users
cannot create files in that directory; a stale mtime means inactive)
so the updater defers; the updater does not trust the flag alone.
Logs should go to `%LOCALAPPDATA%`, not ProgramData. Uninstall removes task, config and exes.
