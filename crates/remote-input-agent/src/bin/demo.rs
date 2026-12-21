//! Manual test harness (Windows): starts hooks + overlay, simulates a
//! remote seat moving/clicking, Ctrl+Alt+Shift+F12 = emergency stop.
//! On non-Windows it just explains itself (core logic is unit-tested).

#[cfg(windows)]
fn main() {
    use remote_input_mux::core::{Point, RemoteEvent};
    use remote_input_mux::windows as mux_win;

    mux_win::restore_after_crash();
    mux_win::start().expect("start input multiplexer");
    let gen = mux_win::current_generation();
    println!("input-mux demo: overlay = remote pointer; emergency stop = Ctrl+Alt+Shift+F12");
    std::thread::spawn(move || {
        // Simulate remote pointer sweeping; system cursor must NOT follow.
        for i in 0..200 {
            let pos = Point { x: 200 + i * 3, y: 300 };
            mux_win::handle_remote(gen, RemoteEvent::Move { pos });
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    });
    mux_win::run_loop();
    mux_win::cleanup();
    println!("cleaned up: hooks removed, overlay destroyed, host cursor restored, screen NOT locked");
}

#[cfg(not(windows))]
fn main() {
    println!("input-mux-demo is Windows-only; run `cargo test` for the core logic tests.");
}
