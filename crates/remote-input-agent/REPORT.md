# E-input REPORT — Input multiplexer Rust 2 chuột / 2 bàn phím

Ngày: 2026-12-20. Phạm vi: chỉ `~/workspace/remote-project/E-input/`.
Máy đích: Windows, 4GB RAM, 1366×768 (máy Hàn Quốc). Không dùng MouseMux.
Tham khảo logic openMouse (Apache-2.0) — xem `NOTICE.md`, không copy code C++.

## 1. File đã tạo

| File | Nội dung |
|---|---|
| `Cargo.toml` | crate `remote-input-mux`, `windows` 0.58 (target-gated), feature `vigem` (vigem-client 0.1.4), profile release `opt-level=z, lto, strip, panic=abort` |
| `src/core.rs` (~585 dòng) | State machine thuần Rust, test được mọi OS: seat/ownership, drag guard, text lease, IME state 2 seat, game mode, rate limit, generation, watchdog logic, emergency chord |
| `src/windows/mod.rs` (~640 dòng) | WH_MOUSE_LL + WH_KEYBOARD_LL, Raw Input sink, overlay layered click-through, SendInput (click/wheel/key/Unicode/relative), cleanup/watchdog/emergency |
| `src/gamepad.rs` | `PadState` chuẩn hoá, `PadManager` nhiều pad/seat, backend ViGEm Xbox 360 + rumble ngược (feature `vigem`) |
| `src/bin/demo.rs` | Harness test tay trên Windows (overlay quét, phím khẩn cấp) |
| `tests/core_tests.rs` | 20 unit test logic |
| `README.md`, `NOTICE.md`, `REPORT.md` | Tài liệu + credit Apache-2.0 |
| `.omni/` | Bằng chứng gọi OmniRoute (args/out, không secret) |

## 2. Kiến trúc

- **Seat 0 host**: chuột/phím vật lý, sở hữu system cursor thật. Hook chỉ
  *quan sát* (vị trí, click vào cửa sổ nào, timestamp gõ phím), luôn
  `CallNextHookEx`, không bao giờ chặn/sửa input host.
- **Seat 1 remote**: API `windows::handle_remote(generation, RemoteEvent)`
  nhận move/click/wheel/key/text-commit/composition từ kênh đã xác thực của
  RustDesk core (agent D). `RemoteEvent` **không có trường seat** → remote
  không thể giả mạo input host qua API này (phân loại cấu trúc, không phải
  kiểm tra runtime).
- **Move remote = overlay only**: cửa sổ layered, transparent, topmost,
  toolwindow, no-activate, màu cam riêng, click-through. Không kéo system
  cursor. Chỉ khi **click/wheel/drag** mới "mượn" cursor: lưu vị trí host →
  `SetCursorPos` điểm remote → `BringWindowToTop`+`SetForegroundWindow` cửa
  sổ dưới điểm → `SendInput` → trả cursor về vị trí host (drag thì giữ tới
  khi thả, vì Windows drag dùng cursor thật — trong lúc remote kéo, host
  tạm mất cursor, đây là giới hạn thật, có drag guard chặn seat kia click).
- **Wheel theo seat**: steer cursor tới điểm remote, inject wheel/hwheel,
  restore — cuộn đúng cửa sổ dưới pointer remote, không phụ thuộc focus.
- **Keyboard steering**: phím remote chỉ inject khi cửa sổ remote đã click
  đang là foreground; chưa foreground thì `Defer` (chờ click steer), không
  giật focus khi host đang gõ. Key-up luôn được gửi (không kẹt phím).
- **Chống injection loop**: mọi `SendInput` gắn `dwExtraInfo=INJECT_MAGIC`;
  hook bỏ qua event có magic hoặc cờ `LLMHF_INJECTED`/`LLKHF_INJECTED`
  (kể cả instance thứ hai, vì Windows tự gắn cờ injected).
- **Rate limit**: token bucket 2000 event/s, burst 4000 (đủ chuột game
  1000Hz sau khi client coalesce theo frame; chặn flood). Delta relative
  clamp ±2000.
- **Generation**: tăng mỗi lần disconnect/chuyển đường; event của session/
  đường cũ bị reject `stale generation` — hàng đợi relay cũ không inject
  được sau khi đã chuyển direct.
- **Watchdog**: timer overlay 500ms nuôi heartbeat; thread watchdog kiểm tra
  1s/lần, loop treo >3s → cleanup cưỡng bức. Crash cứng (process chết):
  watchdog trong process không chạy được nữa → agent D supervisor gọi
  `restore_after_crash()` lúc khởi động lại (unclip, hiện cursor, nhả
  modifier). Phím tắt thoát khẩn cấp tại chỗ: **Ctrl+Alt+Shift+F12**
  (đọc qua LL hook, thread-id mirror lock-free để không phụ thuộc mutex).
- **Ngắt remote**: `on_disconnect()` = cleanup đầy đủ: nhả hết phím/nút/
  modifier đang giữ, gỡ hook, hủy overlay, `ClipCursor(NULL)`, hiện lại
  cursor, trả cursor host. **Không khóa màn hình, không đăng xuất** —
  người tại chỗ dùng máy tiếp ngay. Cleanup idempotent, gọi lặp an toàn.
- **Privilege**: chạy trong interactive user session (per-session agent).
  Service Session 0 không hook/inject được desktop user. UIPI chặn inject
  vào cửa sổ elevated (integrity cao hơn) — hiện tượng "input không tới",
  không bypass; muốn cross-integrity hợp lệ cần UIAccess manifest + ký số
  (quyết định của B/D, chưa làm).

## 3. Mức làm được thật / giới hạn thật (không hứa độc lập tuyệt đối)

Windows có **một** system cursor, **một** foreground window, **một** keyboard
focus. Do đó:

- ✅ 2 pointer nhìn thấy đồng thời (cursor host + overlay remote màu riêng),
  di chuyển độc lập thật.
- ✅ Click luân phiên trên 2 cửa sổ khác nhau; mỗi click steer focus sang
  cửa sổ đó. Gõ phím luân phiên theo cửa sổ đã click.
- ❌ 2 bàn phím gõ *đồng thời thật* vào 2 cửa sổ: không thể trên một
  desktop Windows thường (kể cả MouseMux cũng steering theo focus).
  Trải nghiệm đúng là chuyển focus nhanh + lease chống trộn chữ.
- ⚠️ Remote drag tạm chiếm system cursor; host click trong lúc đó không
  lấy được steering ownership (drag guard), thả chuột là trả ngay.
- ⚠️ `SetForegroundWindow` có thể bị foreground-lock của Windows từ chối
  trong một số tình huống (app khác đang giữ foreground lâu); click inject
  thường tự kích hoạt cửa sổ, nhưng cần test thật trên máy Hàn Quốc.
  Không dùng hack `AttachThreadInput` (rủi ro treo/IME).
- ⚠️ App elevated / secure desktop (UAC, màn hình khóa) / anti-cheat:
  input ảo bị chặn hoặc gắn cờ injected. Không bypass.

## 4. IME hai seat (bắt buộc đã thiết kế + code phần host)

- Host giữ nguyên IME/layout/composition: code **không bao giờ** gọi
  `ImmAssociateContext`/`ActivateKeyboardLayout`/đổi layout hệ thống.
- Remote IME ở phía web/client: `compositionstart/update/end` trong trình
  duyệt; chỉ **text Unicode đã chốt** (`TextCommit`) qua wire. Phím điều
  khiển/game đi đường `KeyEvent` (vk+scan) riêng.
- API: `RemoteEvent::Text(TextCommit)`, `RemoteEvent::Composition{active}`
  (chỉ trạng thái, text đang compose không bao giờ inject),
  `RemoteEvent::Key(KeyEvent)`. Mỗi seat có `ImeState` riêng
  (composing, cửa sổ đích, last activity).
- Chèn Unicode: `SendInput` + `KEYEVENTF_UNICODE` từng UTF-16 code unit
  (giữ surrogate pair), chunk 256. So sánh: `PostMessage WM_CHAR` — nhiều
  app/Chromium/Electron bỏ qua hoặc xử lý sai, không có caret semantics;
  UIA `ValuePattern` — chỉ control nào expose, thay toàn bộ value, hỏng
  sửa từng chữ. `KEYEVENTF_UNICODE` là đường giống gõ thật nhất cho
  Win32/Chromium/Electron/UWP. Giới hạn: game đọc Raw Input/DirectInput
  bỏ qua Unicode injection → game mode dùng raw key, tắt text/IME.
- Cùng một ô nhập: **text lease** 1.5s — seat đang gõ giữ lease, seat kia
  commit bị `Defer` (client retry), tránh chèn xen kẽ hỏng composition.
  Hai cửa sổ khác nhau: host typing guard 800ms — remote commit bị defer
  ngay sau khi host gõ để không giật focus phá composition host đang dở
  (vd host gõ Hàn dở + remote gõ Việt cửa sổ khác).
- Lease là **per-window** (tối đa 64 cửa sổ, prune hết hạn): bản đầu dùng
  một slot lease duy nhất nên seat kia chạm cửa sổ khác là reset lease,
  mở lại đường chèn xen kẽ — đã sửa + test. Host gõ vật lý thì lease
  chuyển cưỡng bức sang host (thực tế đã gõ), remote acquire vẫn Defer.
  Lease cũng áp cho **remote click** (không dời caret khi host đang gõ)
  và **wheel** (không cuộn field host đang compose; wheel khi đang drag
  hoặc remote đang compose cũng bị chặn/defer). Wheel trong game mode
  inject tại cursor hiện tại, không steer absolute làm giật ngắm.
- Validate commit: ≤512 ký tự, chặn control char (trừ tab/newline).
- Nhả modifier (Shift/Ctrl/Alt/Win/AltGr hai phía) trong mọi cleanup →
  Caps/Shift/AltGr không kẹt sau ngắt/crash/chuyển đường. (CapsLock là
  toggle: không tự đảo trạng thái host; test plan kiểm tra riêng.)

## 5. Game mode

- `enter_game_mode(controller)`: đúng **một** seat điều khiển chính (một
  nhân vật/một ngắm); seat còn lại chỉ xem/overlay, click bị reject vì sẽ
  giật focus khỏi game. Tách thật chỉ khi game split-screen/nhiều instance
  (ngoài phạm vi một desktop).
- Relative mouse dx/dy → `SendInput MOUSEEVENTF_MOVE` không absolute
  (FPS pointer-lock phía client gửi delta). Raw key nhiều phím đồng thời
  (set phím đang giữ, W+A+Space...). Tắt IME/text-commit trong game.
- Mất focus/ngắt/crash/thoát game: nhả hết phím+chuột+modifier, unclip,
  hiện cursor, restore vị trí host.
- Anti-cheat: `SendInput` bị gắn cờ injected, Raw Input `hDevice=null`;
  nhiều anti-cheat chặn/flag input ảo và ViGEm. Không bypass, không hứa
  chơi được game có anti-cheat kernel.

## 6. Gamepad host (mốc tối thiểu: ngang Chrome Remote Desktop)

- Virtual Xbox 360/XInput qua **ViGEmBus** (driver ký số, installer B cài
  riêng; không bundle driver tự chế/unsigned). Feature `vigem`,
  `vigem-client` pure Rust. Nhiều pad theo seat (`PadManager`, slot/seat),
  rumble ngược qua ViGEm notification → client `GamepadHapticActuator`.
  Ngắt/chuyển đường: gửi report neutral rồi unplug — không kẹt nút.
  Không có ViGEmBus → lỗi mềm, degrade chuột/phím, không crash.
- Không dựa gamepad RustDesk gốc (patchy). Client map Xbox/PlayStation/
  generic → `PadState` chuẩn hoá (browser Gamepad API `mapping=standard`;
  pad không standard cần bảng map phía rclient fork).
- Giới hạn: chỉ XInput; game DirectInput-only thấy generic HID, mapping có
  thể lệch; anti-cheat có thể chặn virtual HID/ViGEm.
- **Benchmark so CRD (test plan, chưa chạy — cần máy Hàn Quốc + tay cầm
  thật)**: cùng tay cầm + cùng game, đo CRD vs bản này: nhận pad (Y/N),
  analog stick/trigger độ phân giải + deadzone, rumble (Y/N, độ trễ cảm
  nhận), polling rate hiệu dụng, input latency (mục 8), ngắt giữa lúc giữ
  nút có kẹt không. Tiêu chí đạt: ít nhất ngang CRD mọi mục trên.

## 7. Đường truyền: direct P2P ưu tiên, relay fallback, chọn theo chất lượng

- Input channel ưu tiên **direct P2P / WebRTC datachannel**; fallback relay
  **Singapore** (VPS2) hoặc Cloudflare. **Hong Kong VPS đã xóa — không có
  relay Hong Kong** trong mọi test plan.
- Chọn đường theo chất lượng đo thật: RTT/jitter/loss của direct vs
  Cloudflare (và relay Singapore), tự chuyển sang đường ổn định hơn với
  hysteresis (tránh nhảy qua lại), quyết định ở agent D/rclient.
- Chuyển đường không kẹt phím: D gọi `on_path_switch()` → nhả hết
  phím/nút/modifier + bump generation (event đường cũ thành stale) trước
  khi nhận event đường mới. Đã có unit test.
- Đo riêng direct vs relay: ping RTT p50/p95, jitter, loss%, input latency
  (timestamp gửi event → frame hình phản hồi / echo), ghi bảng so sánh
  direct / relay Singapore / Cloudflare trong test máy Hàn Quốc.

## 8. rclient fork: hiện có / thiếu / phải fork

Hiện có (theo STATE.md): rclient web tại `/rustdesk/`, relay Singapore,
hiển thị + chuột/phím cơ bản qua kênh RustDesk, chưa P2P thật.
Thiếu cho E và **phải fork rclient** (phần web client, không sửa được từ
host crate này):

1. IME: hidden textarea + `compositionstart/update/end`, chỉ gửi text đã
   chốt; hiện keydown-only sẽ vỡ tiếng Việt/Hàn/Trung/Nhật.
2. Gamepad: Gamepad API polling theo rAF, map PS/generic → `PadState`,
   rumble ngược `vibrationActuator`.
3. Game mode: Pointer Lock + relative dx/dy, raw key set, tắt IME khi game.
4. Kênh input riêng typed (WebRTC datachannel hoặc WS subchannel qua
   session ticket của A) mang `RemoteEvent` + generation + pad state +
   rumble, tách khỏi kênh hình; hoặc mở rộng protocol RustDesk (fork core
   sâu hơn — không khuyến nghị giai đoạn này).
5. Đo chất lượng đường (RTT/jitter/loss) + logic chuyển direct/relay/
   Cloudflare, báo host gọi `on_path_switch()`.
6. Overlay phía client (nếu muốn thấy pointer host) + coalesce move theo
   frame (≤ tần số quét) để không flood rate limit.

Host side (crate này) đã sẵn API nhận; D nối kênh vào `handle_remote`.

## 9. Ngân sách máy 4GB: chỉ chạy khi bật, số đo thật

Trần ngân sách: idle CPU ~0, RAM vài chục MB tối đa, không polling thừa.
**Mặc định tắt**: dual-input chỉ cài hook/overlay khi D gọi `start()` lúc
remote connect, `cleanup()` lúc ngắt là gỡ hết; gamepad feature `vigem`
tắt mặc định lúc compile, virtual pad chỉ tạo khi client thật sự có tay cầm
và bật gamepad. Không remote + không gamepad = không hook, không overlay,
không thread, không timer của crate này tồn tại.

Audit polling (sau tối ưu đợt này):
- Message loop `GetMessageW` blocking — không busy/poll.
- Timer heartbeat 500ms chỉ tồn tại khi overlay tồn tại (trong phiên).
- Watchdog thread ngủ 1s/lần **và tự thoát hẳn** khi cleanup/disarm hoặc
  phiên mới thay thế (generation) — trước đây thread sống mãi sau ngắt,
  đã sửa. Gamepad: không poll phía host, rumble event-driven, thread
  notification chỉ theo pad đang attach.
- Hook callback O(1), `try_lock`, không allocation trên đường host move.

Số đo thật tại VM này (`cargo run --release --example bench`,
`examples/bench.rs`, Linux x86_64 — core logic, chưa phải exe Windows):

| Chỉ số | Đo thật |
|---|---|
| `size_of::<Multiplexer>` | 336 B |
| `size_of::<PadManager>` / `RemoteEvent` | 48 B / 24 B |
| RSS tiến trình bench (core) | ~2.0–2.2 MiB (VmRSS); peak ru_maxrss 11 MiB |
| CPU toàn bench (gồm 2s idle sleep) | user 0.032s / wall 2.05s; phần idle ~0 |
| Quyết định move | 12–28 ns/event (1M event) |
| 300k click+text decision | ~20–22 ms |
| Binary demo release (Linux stub) | 276 KB; bench 320 KB |

Kết luận ngân sách: core logic không đáng kể so với trần vài chục MB;
phần chưa đo được là working set tiến trình Windows thật (Win32 DLL dùng
chung + overlay + hook) — ước 5–10MB, **phải đo trên máy Hàn Quốc**
(mục 11.10). Ngưỡng hành động nếu vượt: working set >30MB hoặc idle CPU
>0.5% khi không remote → tắt mặc định gamepad/overlay, rà lại D có gọi
`start()` thừa không; >50MB → không ship tính năng dual-input mặc định.
Exe Windows chưa link tại đây (thiếu mingw/MSVC; `cargo check` gnu+msvc
pass) nên size exe Windows vẫn là ước 300–500KB, đo thật ở CI của D.

## 10. Build / test đã chạy thật (VM Linux này)

```
cargo test                                            → 20/20 pass
cargo check --target x86_64-pc-windows-gnu            → OK
cargo check --target x86_64-pc-windows-gnu --features vigem → OK
cargo check --target x86_64-pc-windows-msvc           → OK
cargo check --target x86_64-pc-windows-msvc --features vigem → OK
cargo build --release (Linux stub demo)               → OK, 276KB
cargo build --release --target x86_64-pc-windows-gnu  → FAIL link: thiếu x86_64-w64-mingw32-gcc
```

Unit test phủ: overlay-only move, click steer+claim, drag guard 2 chiều
(gồm host click giữa remote drag không cướp steering/foreground),
stale generation, rate limit, keyboard steering/defer/key-up luôn gửi,
IME commit validate + composition per-seat, same-field lease, host IME
guard, game exclusive + multi-key + release-all, disconnect bump
generation, emergency idempotent + chord, watchdog stall, wheel theo
pointer, gamepad neutral-trước-unplug + slot trùng.

Chưa test được tại đây: mọi hành vi Win32 thật (hook, overlay, SendInput,
focus, ViGEm) — cần máy Windows/máy Hàn Quốc, mục 11.

## 11. Test plan máy Hàn Quốc (DESKTOP-3P2ECNV, 4GB, 1366×768)

1. Chạy demo: overlay cam quét, system cursor host **không** bị kéo;
   host di chuột/click bình thường trong lúc overlay chạy.
2. Remote click Notepad, host click Explorer: focus luân phiên đúng;
   remote gõ chỉ vào Notepad, host gõ chỉ vào Explorer (luân phiên).
3. Drag: remote kéo cửa sổ/file, host click chen → không giành; thả →
   cursor trả host. Host kéo, remote click → reject.
4. Wheel remote trên trình duyệt khi focus ở app khác: cuộn đúng chỗ.
5. IME: Việt Telex + VNI, Hàn, Trung (pinyin), Nhật (romaji) từ web
   client vào Notepad/Chrome/Word; host gõ Hàn dở ở cửa sổ A + remote
   Việt cửa sổ B (không trộn, không vỡ composition host); cùng một ô:
   hai seat gõ xen kẽ (lease defer, không chèn hỏng); Caps/Shift/AltGr
   giữ rồi ngắt remote → không kẹt.
6. Ngắt remote giữa lúc giữ phím/chuột: nhả hết, hook/overlay biến mất,
   **màn hình không khóa**, host dùng tiếp ngay. Kill process giữa drag/
   game → supervisor restart + `restore_after_crash()` → cursor hiện,
   không kẹt phím. Ctrl+Alt+Shift+F12 thoát khẩn cấp.
7. Game nhẹ (vd game 2D/HTML5) + FPS nhẹ: relative mouse, W+A+Shift+Space
   đồng thời, seat kia click bị chặn, mất focus nhả phím; đo input
   latency direct vs relay Singapore vs Cloudflare (bảng p50/p95).
8. Gamepad Xbox + PlayStation + generic: nhận pad, analog/trigger,
   rumble, ngắt khi giữ nút; benchmark ngang CRD cùng tay cầm/game (mục 6).
9. Chuyển đường direct↔relay↔Cloudflare giữa lúc giữ phím: không kẹt,
   event cũ không inject. Đo RTT/jitter/loss từng đường.
10. Đo RAM/CPU idle + lúc remote (Task Manager), size exe thật; app
    elevated (Task Manager admin) xác nhận giới hạn UIPI ghi nhận đúng.

## 12. OmniRoute: ai viết / review, findings thật

- Phân công chốt: DeepSeek/OpenCode phần nhẹ/phản biện + Claude review bảo
  mật qua agent chuyên gọi OmniRoute (`omniroute/`). Kết quả ở đó lúc E
  kiểm tra: **cả 4 file đều lỗi** (Claude model không có trong catalog,
  Codex timeout, DeepSeek circuit breaker open, Gemini 403 verify account)
  và không có task nào cho E-input. E tự gọi thêm qua OmniRoute:
  - DeepSeek/OpenCode (`opencode-server/deepseek-v4.1-flash-free`) phản
    biện + drag guard/lease: **timeout, không có output**.
  - Claude (`claude-web/claude-sonnet-5`) review bảo mật: **thành công**
    (`.omni/claude-out.txt`). Claude nói rõ chưa có code nên chỉ đưa khung
    vector công khai, không phải finding trên code thật. Findings áp dụng:
    (1) không persist raw keycode → hook chỉ timestamp, core không có field
    lưu lịch sử phím host; (2) magic + early-return chống loop, test cả 2
    instance; (3) watchdog restore `ClipCursor(NULL)` + hiện cursor, test
    kill giữa game; (4) không chạy Session 0, UIPI/UIAccess ghi rõ;
    (5) input remote phải qua kênh xác thực (D chịu trách nhiệm, API
    không có seat giả mạo); (6) disconnect SendInput key-up mọi phím đang
    giữ; (7) không giật focus giữa IME composition (host guard + lease).
  - Claude vòng 2 review trên tóm tắt code thật: **timeout**, chưa có
    cross-review độc lập trên code cuối — cần chạy lại khi OmniRoute ổn.
- Vì OmniRoute không giao được code cho E, crate này do agent E viết trực
  tiếp (báo rõ thay vì giả danh AI khác); phần đã giao mà thiếu: phản biện
  DeepSeek + Claude review vòng 2 trên code thật.
- Tự rà soát thêm (E): emergency chord phụ thuộc `try_lock` có thể bị bỏ
  sót khi mutex bận → đã sửa mirror thread-id lock-free; rate limit 500/s
  có thể chặn chuột game 1000Hz → nâng 2000/s + coalesce phía client.

### Vòng 2 (integration/resource, giao theo thế mạnh, bằng chứng `.omni/*-r2.md`)

| AI / model thật | Việc giao | Kết quả | Áp dụng |
|---|---|---|---|
| Codex `gpt-5.6-terra` (1305 tok) | Integration/resource code | Thiết kế kênh D: bounded queue 256, coalesce move overwrite, wake_pending + PostThreadMessage, PeekMessage tạo queue, watchdog Condvar notify, join UI thread | ✅ PeekMessage queue trong `start()`, watchdog Condvar thay sleep-poll; kênh bounded/coalesce ghi mục 13 cho D (chưa đổi API crate) |
| Claude `claude-sonnet-5` (1197 tok) | Cross-review bảo mật/resource | 7 finding: watchdog race, try_lock install, kill cứng, thread tích lũy, disconnect khác thread, rate limit starve key, seat atomic; hỏi IL/UIPI | ✅ Tách bucket move/control; cleanup khác thread post `WM_CLEANUP` cho owner thread hủy overlay (DestroyWindow khác thread sẽ fail). ⚠️ try_lock install: Claude đọc nhầm — install/cleanup dùng blocking lock, try_lock chỉ ở hook quan sát host. Watchdog 2 thread thoáng qua: vô hại, cleanup idempotent + Condvar thoát ngay. IL/UIPI đã ghi mục 2 |
| DeepSeek `deepseek-v4.1-flash-free` (952 tok) | Phản biện nhẹ + đo 4GB | 8 điểm: rò GDI handle, PostThreadMessage mất wakeup, LL hook timeout gỡ âm thầm, injected loop, SystemTime NTP, WM_TIMER jitter, stack reserve/thread sót, crash sticky modifier; ngưỡng đo Windows chi tiết | ✅ Đồng hồ monotonic `Instant` thay `SystemTime`; PeekMessage queue. GDI: brush DeleteObject mỗi paint, class đăng ký 1 lần/process. Ngưỡng đo (Private WS, handle, GDI<30, thread≤4, hook p99) đưa vào test plan máy Hàn Quốc |
| Gemini `agy/gemini-3-flash` | Phân tích rclient integration | ❌ 403 Access denied (reset 2026-12-21) | Phần rclient vẫn theo thiết kế mục 8, chưa có review Gemini |

Phân công từ nay theo chốt mới: việc tự làm hết được thì tự làm, chỉ phần
khó (multiplexer, security review, tối ưu tài nguyên sâu) mới giao
OmniRoute, không giao tràn lan tốn token.

## 13. Tích hợp vào agent D

1. D thêm dependency path `../E-input`, feature `vigem` nếu B đã cài
   ViGEmBus. Chạy trong **user session agent**, không phải service Session 0.
2. Connect (đã xác thực session): `restore_after_crash()` → `start()` →
   thread `run_loop()` (D giữ ownership + join khi cleanup, không gọi
   run_loop từ worker remote). Kênh event theo Codex review: bounded queue
   ~256, move coalesce overwrite (chỉ giữ move mới nhất), click/key/text
   không drop — đầy queue thì backpressure transport; wake bằng
   PostThreadMessage + cờ wake_pending, không polling.
3. Gamepad: tạo `PadManager`, attach `VigemPad::connect(rumble_tx)`,
   forward `PadState`, gửi `Rumble` ngược client.
4. Chuyển đường: `on_path_switch()` rồi lấy generation mới cấp cho client.
   Disconnect/emergency: `on_disconnect()`/`cleanup()`, **không khóa màn
   hình**. Supervisor: process chết → restart + `restore_after_crash()`.
5. GitHub Actions Windows build (msvc) + đo size/RAM thật, chạy test plan
   mục 11 trên máy Hàn Quốc trước khi hứa tính năng 2 chuột/2 phím cho user.

## 14. Tích hợp host agent / rclient capability (2026-12-20 23:40 +07)

- `src/integration.rs`: `SessionController` là cửa duy nhất broker/rclient ↔
  mux. Capability chỉ từ probe thật (Windows interactive session qua
  `ProcessIdToSessionId != 0`, ViGEm compiled, consent driver); config/web
  flag không bật được capability. Guest view bị reject trước queue.
- Mặc định tắt hết: hook/overlay chỉ start khi bật dual (thread owner
  start+run_loop, ready sau khi hook cài xong), virtual pad chỉ tạo khi
  gamepad bật + pad thật gửi state đầu; connect fail → capability gamepad
  hạ xuống kèm lý do thật. Move coalesce slot riêng, control FIFO 256 đầy
  trả `queue_full` (không drop key-up), generation check 2 lần
  (enqueue + dequeue), disconnect/disable/path-switch nhả phím/chuột/pad,
  không khóa màn.
- `src/bin/host_agent.rs` (`remote-input-agent`, JSON-lines stdin/stdout,
  không mở socket): broker launch trong phiên user sau redeem ticket với
  `--permission=control|view` (mặc định view). Nhận dual-input/game-mode/
  gamepad-enabled/event/gamepad/path-switch/disconnect; trả `input-state`
  + capabilities thật để rclient fork postMessage `remote-capabilities`
  cho C-web. IME text defer trả `input-deferred` (chưa inject, resend an toàn).
- C-web sửa fake toggle: bỏ `state.features.dualInput` làm nguồn capability,
  gamepad mặc định tắt + không poll rAF khi tắt, setGame gửi `game-mode`
  xuống host, đóng phiên gửi tắt game/dual/gamepad trước disconnect.
- OmniRoute vòng này: Codex `gpt-5.6-terra` thiết kế session/capability,
  Claude `claude-sonnet-5` review bảo mật (`.omni/integration-*.md`);
  đã áp queue tách move/control, generation dequeue-check, view-reject
  trước queue, capability downgrade khi ViGEm fail.
- Test thật: `cargo test` 20 core + 8 integration pass;
  `cargo check` windows-gnu, windows-gnu+vigem, windows-msvc+vigem pass;
  host-agent release Linux 344,336 B, smoke: capability false + lý do,
  dual bị reject, view-only bị reject `guest_view_only`.
- CHƯA xong/chưa test: broker/rclient gateway chưa nối IPC này vào phiên
  thật (host đích vẫn RustDesk chính thức, fork D chưa build), chưa đóng
  gói host-agent vào installer, máy Hàn Quốc chưa test Win32/IME/game/
  gamepad thật. Toggle trên web live vẫn disabled đúng cho tới khi broker
  relay capability thật từ host agent.
