# Changelog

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
