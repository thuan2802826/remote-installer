# Changelog

## 1.3.3

- Fix NSIS "Error opening file for writing:
  C:\Program Files\Remote\remote-setup.exe" Abort/Retry/Ignore dialog
  when a leftover setup GUI from a previous attempt still holds the
  payload file locked. Payload now extracts into a per-session
  `setup-<pid>` subdirectory of the install directory (still Program
  Files, never %TEMP%) and the GUI runs from there, so extraction can
  never collide with a locked file. A failed enrollment removes only
  the session payload and leaves any existing install/binding intact.
  CI regression test simulates the locked old GUI on the runner.
- Failed installs now send the tail of setup.log (redacted client- and
  server-side: installer codes, passwords, tokens, RustDesk IDs) to the
  backend, authenticated by the one-time code or existing device
  binding, so support reads it server-side instead of asking for
  screenshots. The GUI says the error log was sent for support.
- Version bumped to 1.3.3 everywhere.

## 1.3.2

- Bridge fix for upgrade failing with "RustDesk service failed to
  start": setup now logs full SCM diagnostics (ImagePath, account,
  start type, state, Win32/service exit codes) at every start
  decision, closes leftover RustDesk GUI/tray processes before
  replacing the exe or starting the service (an open GUI held the IPC
  and the service exited immediately), and on start failure deletes
  the stale registration, re-registers cleanly from the canonical
  exe, verifies ImagePath is exactly `"<exe>" --service` (rewriting
  ImagePath + LocalSystem account in place if not), then retries.
- New own-built `remote-service` crate (RemoteService, SYSTEM):
  presence heartbeat, boot auto-update check, supervision core with
  restart backoff. First step of the own-service + remote-core +
  own-web-client architecture; CI proves real SCM
  install/start/stop/delete on the Windows runner. Not yet wired into
  the installer payload — scheduled tasks remain the bridge.
- Version bumped to 1.3.2 everywhere.

## 1.3.1

- Fix upgrade install failing with "RustDesk installation timed out
  (exe not present)" on a machine that had RustDesk before but whose
  `C:\Program Files\RustDesk\rustdesk.exe` was missing/corrupt:
  `--silent-install` exits 0 in seconds and installs nothing in that
  state, so setup now probes exe/service state into setup.log and
  repairs manually — stops the RustDesk service if running, places
  the bundled pinned rustdesk.exe at the canonical path (staged copy,
  size-verified, locked/corrupt destination replaced or renamed
  aside), then continues with --install-service, auto-start and
  service start as usual. The same manual repair backs a failed
  --install-service, and a service that will not start is
  re-registered via --install-service from the repaired exe before
  one retry. A stray `Program Files (x86)` copy is probed/logged
  only; the canonical destination is unchanged.
- Version bumped to 1.3.1 everywhere (Cargo workspace, NSIS,
  .rc resources, setup manifest, CI FileVersion assert).

## 1.3.0

- Fix installer hanging on "Đang cài đặt RustDesk": all child processes
  now run with null stdio + hard timeouts (silent-install 120s with
  early success when rustdesk.exe appears, install-service 60s,
  --option/--password/--get-id 15s, MeshCentral removal 60s), sub-step
  logging in setup.log, detailed GUI steps, idempotent resume of a
  partial RustDesk install.
- Fix device showing Offline after enroll: config/options/password are
  written before the final service restart, the service must reach
  Running, and outbound remote.serverlab.cv:21116 is verified before
  success (clear error instead of a false "done").
- Reinstall reuses the existing device.json binding when the account
  matches (heartbeat-probed; legacy bindings without a stored username
  are probed too): no duplicate enroll, credential unchanged.
- Dual input: checkbox now installs the logon input agent
  (RemoteInputAgent task, BUILTIN\Users least privilege), input.json
  with the enroll-issued inputToken, ACL tightened to the console
  user's SID (BUILTIN\Users fallback). Default still off. Unticked
  installs remove task/config/exe. Payload/CI wiring in place; the
  remote-input-agent crate itself is integrated by the coordinator and
  CI fails loudly until it exists.
- Resident agent: RemoteHeartbeat is now a boot-triggered SYSTEM
  heartbeat-loop (presence WebSocket wss /api/host/presence-ws with
  15s ping and 1..60s reconnect backoff; HTTP heartbeat 30s ±5s,
  offline backoff to 300s, ~1-2KB/30s), replacing the 5-minute
  one-shot task; old installs migrate automatically. Single-instance
  mutex + IgnoreNew, restart on failure.
- Signed auto-update at boot (RemoteUpdate task, 2min delay), on
  presence push, and via 6h-throttled heartbeat piggyback: Ed25519
  manifest verification, allowlisted agent exes only, HTTPS-only from
  remote.serverlab.cv with redirects refused, anti-downgrade, staging
  ACL, session-aware deferral, --version + trial-heartbeat health
  check, rollback, .old kept until heartbeat-confirmed. RustDesk and
  the installer are not auto-updated.
- Version unified at 1.3.0 (Cargo workspace is the source of truth;
  CI asserts NSIS/.rc match).

## 1.2.2

- Previous live release (see git history).
