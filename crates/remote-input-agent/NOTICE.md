# NOTICE

This crate is an original Rust reimplementation informed by the *logic* of
**openMouse** (https://github.com/alstonmendonca/openMouse), licensed under
the Apache License 2.0:

- Raw Input to distinguish physical devices,
- `WH_MOUSE_LL` intercept / re-inject per seat,
- overlay pointer for the non-system seat,
- click-to-own / keyboard steering to the clicked window
  (Windows has a single foreground window).

No openMouse C++ source code was copied. Files written for this project
(all of them, from scratch): `src/lib.rs`, `src/core.rs`, `src/gamepad.rs`,
`src/windows/mod.rs`, `src/bin/demo.rs`, `tests/core_tests.rs`.
This crate itself is licensed Apache-2.0 (see `Cargo.toml`).

Optional dependency `vigem-client` (feature `vigem`) talks to the signed
ViGEmBus driver, which must be installed separately; no driver is bundled.
