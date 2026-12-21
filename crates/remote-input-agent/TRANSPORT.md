# Host input agent — transport contract (dual-input integration)

Binary: `remote-input-agent` (crate `remote-input-mux` v0.2.0).
Resident in the interactive user session; dials OUT; never listens.
The agent never self-updates — the installer/updater (remote-agent) owns
the exe swap, guided by `--version` and the `input-active` flag file.

## Launch / config

```
remote-input-agent --config <path>     # WS relay mode
remote-input-agent --stdin [--permission=control|view]   # local broker IPC
remote-input-agent --version           # "remote-input-agent 0.2.0"
(remote-input-agent with no args = dormant, exit 0)
```

Config JSON beside which `input-active` (flag) and `input-agent.log` live:

```json
{ "deviceId": "…", "inputToken": "…", "apiBase": "https://remote.serverlab.cv",
  "dualInput": true, "agentVersion": "0.2.0" }
```

- Missing/unreadable config, bad JSON, missing `deviceId`/`inputToken`, or
  `dualInput != true` → **dormant: exit 0, print nothing**.
- Consent is bound to the config: it is re-read before every (re)connect,
  before every dual/gamepad enable, and every 30 s while connected.
  Flipping `dualInput` to false (or deleting the config) releases all
  input and the agent exits 0. Token rotation is picked up on reconnect.
- `apiBase` → WS URL: `https://host` → `wss://host/api/host/input-ws`
  (`http://` → `ws://` for local mock; a base already ending in
  `/api/host/input-ws` is used as-is). Default `https://remote.serverlab.cv`.
- Optional `"permission":"view"` pins the agent view-only; otherwise WS
  mode defaults to control (the backend only relays a controlling
  client) and stdin mode defaults to view (fail closed).
- Single instance: Windows named mutex `Local\RemoteInputAgent-<deviceId>`;
  a second instance exits 0 silently.
- `input-active` flag file: created (content `pid=…\ngeneration=…`) only
  while dual-input is actually ON (client controlling); removed on
  dual-off / disconnect / transport loss / shutdown / panic. The updater
  must not swap the exe while it exists; send `{type:"shutdown"}` (via
  relay or stdin) and wait for exit instead.
- Log: `input-agent.log` beside config, ~1 MiB rotation to `.log.old`,
  lifecycle events only — never the token, never key/text content.
  Local indicator = overlay cursor while dual is on + this log + flag.

## WS handshake

First message from agent, immediately after connect:

```json
{"type":"host-auth","deviceId":"…","inputToken":"…","agentVersion":"0.2.0",
 "capabilities":{"dualInput":{"supported":true,"reason":""},
                 "gameMode":{"supported":true,"reason":""},
                 "ime":{"supported":true,"reason":""},
                 "gamepad":{"supported":false,"reason":"…"}}}
```

Capabilities are probed on the host (interactive Windows session, ViGEm
compiled + driver consent). `dualInput.supported` is true only after the
interactive-session probe passes; a config/web flag can never turn it on.
Re-probed on every reconnect.

Relay answers (required before any command is accepted):

```json
{"type":"host-ready","generation":42}
```

Optional `"permission":"view"|"control"` on host-ready; downgrading to
view releases all held input immediately (revoke). host-ready may be
re-sent mid-connection to arm a new client session/generation.
Agent replies to host-ready with `input-state` at that generation.
Commands before host-ready → `{"type":"input-error","error":"not_ready"}`.

## Generation rules

- The wire generation comes from host-ready. A message carrying a
  `generation` different from the current wire generation is rejected:
  `{"type":"input-error","error":"stale_generation","generation":<current>}`
  (applies to every command except read-only capabilities/state and
  disconnect, which is always honoured).
- A message with **no** `generation` is accepted: the host stamps the
  current wire generation and forwards into the controller under its
  internal generation (which additionally bumps on dual-off/path-switch/
  disconnect inside one wire session, so queued stale events never inject).
- `input-state.generation` always reports the wire generation.

## Commands (relay → agent), exactly the old stdin shapes

| type | fields | notes |
|---|---|---|
| `capabilities` / `state` | — | always answered with `input-state` |
| `dual-input` | `enabled:bool` | start/stop hooks+overlay; consent re-checked on enable |
| `game-mode` | `enabled:bool` | requires dual on; IME/text rejected while on |
| `gamepad-enabled` | `enabled:bool` | flag only; virtual pad created lazily on first `gamepad` state |
| `event` | `event:{kind,…}` | see event schema below |
| `gamepad` | `index:0..3, connected?:bool, buttons:[…], axes:[…]` | `connected:false` = neutral that slot |
| `path-switch` | — | release held, hooks stay up, internal generation bumps |
| `disconnect` | — | release-all, dual/game/gamepad off; never locks screen |
| `shutdown` | — | release-all, final `input-state`, close WS, exit 0 |
| `host-ready` | `generation, permission?` | arm/re-arm wire session |

### Event schema (`event.event`)

Coordinates are host virtual-screen pixels (physical, DPI-aware).
All numbers are clamped host-side; out-of-range `vk` rejects the event.

```json
{"kind":"move","x":123,"y":456}
{"kind":"move-relative","dx":5,"dy":-3}                  // game mode only, ±2000
{"kind":"button","button":"left|right|middle|x1|x2","down":true,"x":123,"y":456}
{"kind":"wheel","deltaY":-120,"deltaX":0,"x":123,"y":456} // ±12000
{"kind":"key","code":"KeyA","down":true}                  // KeyboardEvent.code
{"kind":"key","vk":65,"scan":30,"down":true,"extended":false} // vk 1..254, wins over code
{"kind":"text","text":"ế"}                                // IME commit, ≤512 chars
{"kind":"composition","active":true}
```

`button` also accepts numeric 0=left,1=middle,2=right,3=x1,4=x2.
Gamepad `buttons` = Browser Gamepad API standard mapping, each entry
`{"pressed":bool,"value":0..1}` or a bare number; `axes` = [lx,ly,rx,ry]
in -1..1 (Y inverted host-side to XInput convention).

## Replies (agent → relay)

Emitted **only** on state change, explicit capabilities/state, host-ready,
failed control command (error + state so the web toggle reverts), error,
deferred, or rumble. Plain events emit nothing.

```json
{"type":"input-state","generation":42,"dualInput":true,"gameMode":false,
 "gamepad":false,"activePads":0,"lockOnDisconnect":false,
 "capabilities":{ …same shape as host-auth… }}
{"type":"input-error","error":"<code or human reason>","generation":42}
{"type":"input-deferred","count":1,"generation":42}
{"type":"gamepad-rumble","index":0,"strong":0.5,"weak":0.25,"duration":200}
```

Error codes: `not_ready`, `stale_generation`, `bad_json`, `bad_event`,
`bad_pad_index`, `unknown_type`, `message_too_large` (stdin),
`guest_view_only`, `dual_input_off`, `gamepad_off`,
`ime_disabled_in_game`, `queue_full`, `dual_input_not_consented`, or a
human-readable Vietnamese capability reason (e.g. dual enable on a
non-interactive host). `input-deferred` = host seat holds the text/IME
lease; nothing was injected, safe to resend after ~200 ms.

## Transport behaviour

- Blocking tungstenite client, native-tls (Schannel on Windows — system
  cert store, no bundled roots; OpenSSL on Linux). No async runtime.
- Message/frame cap 64 KiB both directions (WS config + stdin line cap).
- Ping every 30 s; no traffic for 90 s → reconnect.
- Transport loss (close/error/timeout): **release-all immediately**
  (keys, buttons, pads neutral+unplug, overlay/hooks down, cursor
  restored, flag removed), queue + coalesced move + pending rumble
  dropped — **nothing is buffered across a reconnect**. Reconnect with
  backoff 1 s → 2 → 4 … → 60 s cap, ±25% jitter; backoff resets after a
  session that reached host-ready. Fresh host-auth (re-probed
  capabilities) + fresh host-ready required before input resumes.
- Session lock / secure desktop detected while dual is on (2 s poll of
  the input desktop): release-all + `input-state`; client must re-enable
  dual after unlock. Permission revoke to view: same release-all.
- Startup: DPI awareness (PerMonitorV2, runtime call + msvc manifest),
  `restore_after_crash` (release modifiers, unclip, re-show cursor),
  stale flag cleared (after single-instance lock), panic hook logs +
  removes flag + Windows cleanup.
- Half-failed dual start (overlay/hook error, start timeout) cleans up
  whatever was installed; hooks never run while state says dual off.

## Mock test

`mock_ws_server.py` (stdlib only) plays the relay: asserts host-auth
shape, not-ready rejection, host-ready, stale generation, dual enable
(rejected with probe reason off interactive Windows), no state spam after
plain events, capabilities, disconnect, shutdown. Run it, then launch
the agent with `apiBase:"http://127.0.0.1:<port>"`.
