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
  options (remove old MeshCentral Agent if found; experimental dual
  mouse+keyboard, default off, not integrated yet), install/enroll.
- `crates/remote-agent` — heartbeat/rotate + uninstall cleanup. Not resident:
  runs for a second each minute, zero idle RAM.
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

1. Overlay second cursor + named second keyboard (level 1 dual input).
2. Input multiplexer (level 2): two independent mice/keyboards, raw input,
   release all keys/buttons on disconnect/focus loss, IME composition stays
   on the host (remote IME never changes host IME). Reference: openMouse
   (Apache-2.0). No MouseMux/proprietary components.
3. Slim host fork: drop Flutter/heavy UI, keep capture/codec/network/input;
   report NAT type / direct-vs-relay truthfully; WebRTC direct path for web.
4. Signed installer (currently unsigned: Windows SmartScreen will warn).

## API contract assumed

- `POST /api/installer/code-info {code} -> {username,deviceName,language,expiresAt}` (no consume)
- `POST /api/installer/login {username,password} -> {enrollToken,username}`
- `POST /api/enroll {enrollToken,rustdeskId,credential,name,hostname} -> {deviceId,deviceToken}`
- `POST /api/heartbeat {deviceId,deviceToken,rotateAck?} -> {rotate?,newCredential?}`
