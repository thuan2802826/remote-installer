//! Budget bench (any OS): core state size, event throughput, idle RSS.
//! Run: cargo run --release --example bench
use remote_input_mux::core::*;
use remote_input_mux::gamepad::{PadManager, PadState, VirtualPad};
use std::time::Instant;

struct NoPad;
impl VirtualPad for NoPad {
    fn update(&mut self, _s: PadState) -> Result<(), String> { Ok(()) }
    fn remove(&mut self) {}
}

fn rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS")).map(|l| l.to_string()))
        .and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

fn main() {
    println!("size_of Multiplexer = {} B", std::mem::size_of::<Multiplexer>());
    println!("size_of PadManager<NoPad> = {} B", std::mem::size_of::<PadManager<NoPad>>());
    println!("size_of RemoteEvent = {} B", std::mem::size_of::<RemoteEvent>());
    println!("RSS at start = {} KiB", rss_kb());

    // Throughput: 1M remote moves through the full decision path.
    // (Rate limit raised so the bench measures logic, not the bucket.)
    let cfg = MultiplexerConfig { max_events_per_sec: u32::MAX, burst: u32::MAX, ..Default::default() };
    let mut m = Multiplexer::new(cfg);
    let g = m.generation();
    let n = 1_000_000u64;
    let t = Instant::now();
    let mut overlay = 0u64;
    for i in 0..n {
        let d = m.remote_event(g, RemoteEvent::Move { pos: Point { x: (i % 1366) as i32, y: 100 } }, None, i);
        if d == Decision::OverlayOnly { overlay += 1; }
    }
    let el = t.elapsed();
    println!("{n} move decisions in {el:?} = {:.0} ns/event, overlay={overlay}",
        el.as_nanos() as f64 / n as f64);

    // Mixed click/key/text path.
    let t = Instant::now();
    for i in 0..100_000u64 {
        let now = 2_000_000 + i * 10;
        m.remote_event(g, RemoteEvent::Button { button: Button::Left, down: true, pos: Point { x: 1, y: 1 } }, Some(42), now);
        m.remote_event(g, RemoteEvent::Button { button: Button::Left, down: false, pos: Point { x: 1, y: 1 } }, None, now + 1);
        m.remote_event(g, RemoteEvent::Text(TextCommit { text: "tiếng Việt".into() }), None, now + 2);
    }
    println!("300k click+text decisions in {:?}", t.elapsed());
    println!("RSS after bench = {} KiB", rss_kb());
    // Idle: nothing runs in core when no events arrive (no thread, no timer
    // in the platform-independent layer; Windows layer blocks in GetMessageW).
    let t = Instant::now();
    std::thread::sleep(std::time::Duration::from_secs(2));
    println!("idle sleep 2s wall = {:?}, RSS = {} KiB", t.elapsed(), rss_kb());
}
