# remote-input-mux (agent E)

Two-seat input multiplexer for the Remote project: seat 0 = host physical
mouse/keyboard (owns the system cursor), seat 1 = remote virtual seat
(overlay pointer, click-to-steer). See `REPORT.md` for architecture, honest
limits, IME/game/gamepad design, security review and the Korea-PC test plan.
License/credit: `NOTICE.md` (openMouse logic reference, Apache-2.0).

```rust
// Host agent (agent D), interactive user session, on remote connect:
remote_input_mux::windows::restore_after_crash();
remote_input_mux::windows::start()?;
// per authenticated remote event:
let gen = remote_input_mux::windows::current_generation();
remote_input_mux::windows::handle_remote(gen, event);
// path switch direct<->relay:  windows::on_path_switch();
// disconnect:                  windows::on_disconnect(); // no screen lock
```

Build: `cargo check --target x86_64-pc-windows-msvc` (or `-gnu`);
`--features vigem` adds the virtual Xbox 360 pad backend (ViGEmBus driver
installed separately). Core logic tests: `cargo test` (any OS).
Emergency stop on the host: **Ctrl+Alt+Shift+F12**.

Host agent transport (v0.2.0, dual-input integration): `remote-input-agent
--config <path>` dials out to `wss://<apiBase>/api/host/input-ws`;
`--stdin` keeps the local-broker JSON-lines mode. Full wire contract,
config/dormant/consent rules, generation semantics and mock test:
`TRANSPORT.md` + `mock_ws_server.py`.
